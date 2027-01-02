//! Portable, versioned backups. Restore builds a new data directory before publishing it.
use crate::model::{Credentials, Settings, State};
use crate::payment::key::SavedKey;
use crate::secrets::Keys;
use crate::store::{hex, validate_pdf_name, Store};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

const MANIFEST: &str = "billcraft-backup.json";
/// Since version 2, each plugin belongs to an organization. Opening the data of an older backup
/// gives its plugins to the organizations.
const VERSION: u32 = 2;
const MAX_MANIFEST: u64 = 512 * 1024 * 1024;

#[derive(Clone, Copy, Deserialize)]
pub(crate) struct Contents {
    pub documents: bool,
    pub settings: bool,
    pub credentials: bool,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u32,
    state: State,
    /// The ERP records of the invoices, so that a restored installation does not send them again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    erp: Vec<crate::financial::backup::Entry>,
    /// The packages by booking month, so that a later export continues with a correction.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    booking_exports: Vec<crate::export::booking::storage::Saved>,
    /// What people decided about issues in the overview.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    decisions: Vec<crate::attention::Saved>,
}

pub fn run_cli() -> Result<bool> {
    let argv: Vec<_> = std::env::args_os().skip(1).collect();
    let mut args = argv.iter().cloned();
    let command = args.next();
    let Some(command @ ("backup" | "restore" | "migrate")) =
        command.as_ref().and_then(|arg| arg.to_str())
    else {
        return Ok(false);
    };
    if args.clone().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            "billcraft migrate [--data DIR]\n\
             billcraft backup FILE.zip [--data DIR] [--documents-only | --settings-only] [--include-credentials]\n\
             billcraft restore FILE.zip --data NEW_DIR"
        );
        return Ok(true);
    }
    let file = if command == "migrate" {
        None
    } else {
        let path = args.next().context("Specify the backup ZIP path")?;
        ensure!(
            !path.to_string_lossy().starts_with("--"),
            "Specify the backup ZIP path first"
        );
        Some(PathBuf::from(path))
    };
    let mut dir = None;
    let mut contents = Contents {
        documents: true,
        settings: true,
        credentials: false,
    };
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--data" | "--data-dir") => {
                let path = args.next().context("Specify a path after --data")?;
                ensure!(
                    !path.to_string_lossy().starts_with("--"),
                    "Specify a path after --data"
                );
                dir = Some(PathBuf::from(path));
            }
            Some("--documents-only") if command == "backup" => contents.settings = false,
            Some("--settings-only") if command == "backup" => contents.documents = false,
            Some("--include-credentials") if command == "backup" => contents.credentials = true,
            _ => bail!("Unknown option: {}", arg.to_string_lossy()),
        }
    }
    if command == "restore" {
        let dir = dir.context("Specify a new destination folder with --data")?;
        restore_with(&file.unwrap(), &dir, Keys::Environment { window: false })?;
        println!(
            "Restored to {}. Start BillCraft with --data pointing to that folder.",
            dir.display()
        );
        return Ok(true);
    }
    let dir = dir.unwrap_or_else(|| crate::default_data_dir(!cfg!(feature = "desktop")));
    ensure!(
        dir.join("state.json").is_file() || dir.join("billcraft.sqlite3").is_file(),
        "No BillCraft archive in {}",
        dir.display()
    );
    let store = Store::open_with(&dir, Keys::Environment { window: false })?;
    if let Some(file) = file {
        backup(&store, &file, contents)?;
        println!("Saved backup to {}", file.display());
    } else {
        println!("SQLite storage is ready in {}", dir.display());
    }
    Ok(true)
}

fn selected_state(mut state: State, contents: Contents) -> State {
    if !contents.documents {
        state.documents.clear();
        state.missed_mails.clear();
        state.mail_reminders.clear();
        state.payment_files.clear();
        state.runs.clear();
        state.last_scheduled_run = None;
        for integration in &mut state.integrations {
            integration.processed.clear();
            integration.read_again = None;
            integration.last_run = Default::default();
        }
    }
    if !contents.settings {
        state.settings = Settings::default();
        state.integrations.clear();
        state.plugins = Default::default();
        state.destinations.clear();
        state.tagging_rules.clear();
        state.saved_shares.clear();
        state.notifications.clear();
        for doc in &mut state.documents {
            // These classifications are detached from their rules in an invoice-only backup.
            doc.tags.awaiting_text = false;
            doc.tags.retry_text = None;
            crate::mail_check::stop_auto_accept(doc);
        }
        state.runs.clear();
        state.last_scheduled_run = None;
        state
            .organizations
            .retain(|org| state.documents.iter().any(|doc| doc.org_id == org.id));
        state.vendors.retain(|vendor| {
            state
                .documents
                .iter()
                .any(|doc| doc.vendor_id.as_ref() == Some(&vendor.id))
        });
        // Keep the tags (and their groups) that included invoices still use.
        let used: std::collections::HashSet<&String> = state
            .documents
            .iter()
            .flat_map(|doc| {
                let a = &doc.tags;
                let shares = a.shares.iter().chain(&a.automatic_shares);
                let parts = shares.flat_map(|shares| shares.parts.iter().map(|part| &part.tag));
                a.automatic
                    .iter()
                    .chain(&a.manual)
                    .chain(&a.excluded)
                    .chain(parts)
            })
            .collect();
        state.tags.retain(|tag| used.contains(&tag.id));
        let groups: std::collections::HashSet<String> = state
            .tags
            .iter()
            .filter_map(|tag| tag.group_id.clone())
            .chain(
                state
                    .documents
                    .iter()
                    .flat_map(|doc| doc.tags.cleared_groups.iter().cloned()),
            )
            .collect();
        state.tag_groups.retain(|group| {
            groups.contains(&group.id)
                || (group.requirement != crate::model::Requirement::Optional
                    && state.organizations.iter().any(|o| o.id == group.org_id))
        });
        for org in &mut state.organizations {
            org.vat_number.clear();
            org.skip_before.clear();
            org.export_pattern = Default::default();
            org.payment_accounts.clear();
            org.payment_ocr = Default::default();
            org.ocr_page_usage.clear();
        }
    }
    if !contents.credentials {
        state.settings.smtp.username.clear();
        state.settings.smtp.password.clear();
        for settings in state.notifications.values_mut() {
            settings.url.clear();
            settings.service.clear();
        }
        // These URLs may contain credentials. Arbitrary plugin scripts and configuration
        // can also contain secrets, so export them only alongside saved credentials.
        state.settings.plugin_sources.clear();
        state.settings.desktop_instances.clear();
        state.settings.remote_instance_url.clear();
        state.settings.desktop_default_instance = None;
        state.plugins = Default::default();
        for integration in &mut state.integrations {
            integration.credentials = Credentials::default();
            integration.config.clear();
            integration.secret_config.clear();
            if let Some(email) = &mut integration.email {
                email.username.clear();
                email.password.clear();
            }
        }
        for destination in &mut state.destinations {
            destination.fields.retain(|field, value| {
                !destination.secret_fields.contains(field)
                    && crate::secrets::public_destination_field(field, value)
            });
            if !matches!(
                crate::export::package::legacy_id(&destination.kind),
                "billcraft-folder" | "billcraft-email"
            ) {
                destination.enabled = false;
                destination.exporter_grant = None;
            }
        }
    }
    if !contents.settings {
        for doc in &mut state.documents {
            doc.exports.clear();
        }
    }
    // Without its settings, an integration no longer allows its test invoices to leave.
    crate::test_invoices::apply_permissions(&mut state);
    state
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

// Stream originals, hashing while copying to detect missing or damaged files.
/// The e-invoice beside a PDF, whose name was validated.
fn xml_name(pdf_file: &str) -> String {
    Path::new(pdf_file)
        .with_extension("xml")
        .to_string_lossy()
        .into_owned()
}

fn copy_pdf(mut from: impl Read, mut to: impl Write, expected: &str) -> Result<()> {
    let mut header = [0; 5];
    from.read_exact(&mut header)?;
    ensure!(&header == b"%PDF-", "Invalid PDF header");
    let mut hash = Sha256::new();
    hash.update(header);
    to.write_all(&header)?;
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = from.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
        to.write_all(&buffer[..count])?;
    }
    ensure!(
        expected.is_empty() || hex(&hash.finalize()) == expected,
        "PDF checksum mismatch"
    );
    Ok(())
}

fn backup(store: &Store, path: &Path, contents: Contents) -> Result<()> {
    backup_file(store, parent(path), contents)?.persist_noclobber(path)?;
    Ok(())
}

pub(crate) fn backup_file(
    store: &Store,
    dir: &Path,
    contents: Contents,
) -> Result<tempfile::NamedTempFile> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    write_backup(store, tmp.as_file_mut(), contents)?;
    Ok(tmp)
}

/// Writes a complete backup to an empty file. BillCraft can be used meanwhile.
pub(crate) fn write_backup(store: &Store, file: &mut File, contents: Contents) -> Result<()> {
    ensure!(
        contents.documents || contents.settings,
        "Choose documents, settings, or both"
    );
    ensure!(
        !contents.credentials || contents.settings,
        "Credentials require settings"
    );
    // Somebody can delete an invoice for good while the backup reads the others.
    for _ in 0..5 {
        let manifest = snapshot(store, contents)?;
        if write_zip(store, file, &manifest)? {
            file.sync_all()?;
            return Ok(());
        }
        file.set_len(0)?;
        file.rewind()?;
    }
    bail!("Invoices were deleted during the backup. Try again")
}

/// Everything except the PDFs, from one moment.
fn snapshot(store: &Store, contents: Contents) -> Result<Manifest> {
    let full = contents.documents && contents.settings;
    store.read(|state| {
        ensure!(
            !contents.credentials || !state.secrets.any_unreadable(),
            "BillCraft cannot read some saved credentials, so the backup would miss them. Provide their encryption key and restart BillCraft, enter them again, or make a backup without credentials."
        );
        let mut selected = selected_state(state.clone(), contents);
        // A backup never has OCR keys. Without one, a restored installation could use the account
        // in an environment variable instead, so someone has to turn the provider on again.
        for org in &mut selected.organizations {
            let settings = store.ocr_setup_in(state, &org.id)?;
            if settings.is_some_and(|settings| settings.saved_key != SavedKey::None) {
                org.payment_ocr.enabled = false;
            }
        }
        let state = selected;
        let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
        // Without its invoices, a link has no meaning.
        let erp = if state.documents.is_empty() {
            Vec::new()
        } else {
            crate::financial::backup::save(&db, &state)?
        };
        // They belong to both an invoice and a destination.
        let booking_exports = if state.documents.is_empty() || state.destinations.is_empty() {
            Vec::new()
        } else {
            crate::export::booking::storage::all(&db)?
        };
        let decisions = crate::attention::saved(&db, &state, full)?;
        Ok(Manifest {
            version: VERSION,
            state,
            erp,
            booking_exports,
            decisions,
        })
    })
}

/// Returns false if an invoice was deleted meanwhile, so that the manifest is out of date.
fn write_zip(store: &Store, file: &mut File, manifest: &Manifest) -> Result<bool> {
    let mut zip = ZipWriter::new(file);
    let stored = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .large_file(true);
    let mut written = BTreeSet::new();
    for doc in &manifest.state.documents {
        validate_pdf_name(&doc.pdf_file)?;
        if written.insert(&doc.pdf_file) {
            let pdf = match File::open(store.pdf_path(&doc.pdf_file)) {
                Err(error)
                    if error.kind() == std::io::ErrorKind::NotFound
                        && store.read(|state| {
                            let mut documents = state.documents.iter();
                            !documents.any(|entry| entry.pdf_file == doc.pdf_file)
                        }) =>
                {
                    return Ok(false)
                }
                pdf => pdf.with_context(|| format!("Cannot open {}", doc.pdf_file))?,
            };
            zip.start_file(format!("documents/{}", doc.pdf_file), stored)?;
            copy_pdf(pdf, &mut zip, &doc.pdf_sha256)
                .with_context(|| format!("Cannot back up {}", doc.pdf_file))?;
            match File::open(store.xml_path(&doc.pdf_file)) {
                Ok(mut xml) => {
                    zip.start_file(format!("documents/{}", xml_name(&doc.pdf_file)), stored)?;
                    std::io::copy(&mut xml, &mut zip)?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!("Cannot open the e-invoice beside {}", doc.pdf_file)
                    })
                }
            }
        }
    }
    zip.start_file(
        MANIFEST,
        stored.compression_method(CompressionMethod::Deflated),
    )?;
    serde_json::to_writer(&mut zip, manifest)?;
    zip.finish()?;
    Ok(true)
}

#[cfg(test)]
pub(crate) fn restore(path: &Path, dir: &Path) -> Result<()> {
    restore_with(path, dir, Keys::None)
}

pub(crate) fn restore_with(path: &Path, dir: &Path, keys: Keys) -> Result<()> {
    ensure!(
        fs::symlink_metadata(dir).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
        "Restore requires a new data folder. Move the existing folder aside or choose a new path."
    );
    let mut zip = ZipArchive::new(File::open(path)?)?;
    let mut manifest: Manifest = {
        let mut entry = zip.by_name(MANIFEST)?;
        ensure!(entry.size() <= MAX_MANIFEST, "Backup metadata is too large");
        let mut data = Vec::new();
        entry
            .by_ref()
            .take(MAX_MANIFEST + 1)
            .read_to_end(&mut data)?;
        ensure!(
            data.len() as u64 <= MAX_MANIFEST,
            "Backup metadata is too large"
        );
        serde_json::from_slice(&data)?
    };
    ensure!(
        (1..=VERSION).contains(&manifest.version),
        "Unsupported backup version {}",
        manifest.version
    );
    // The original installation may still run and write to the same folder.
    let bookings = manifest.state.destinations.iter_mut();
    for booking in bookings.filter_map(|dest| dest.booking.as_mut()) {
        if let Some(schedule) = &mut booking.schedule {
            schedule.paused = true;
        }
    }
    for settings in manifest.state.notifications.values_mut() {
        settings.paused = true;
    }
    manifest.state.settings.backup.pause();
    let erp: Vec<_> = manifest.erp.iter().map(|entry| entry.used()).collect();
    crate::plugin_store::assign::assign_erp(&mut manifest.state, &erp);
    let stage = tempfile::tempdir_in(parent(dir))?;
    let documents = stage.path().join("documents");
    fs::create_dir(&documents)?;
    let mut restored = BTreeSet::new();
    for doc in &manifest.state.documents {
        validate_pdf_name(&doc.pdf_file)?;
        if restored.insert(&doc.pdf_file) {
            let entry = zip.by_name(&format!("documents/{}", doc.pdf_file))?;
            let file = File::options()
                .write(true)
                .create_new(true)
                .open(documents.join(&doc.pdf_file))?;
            copy_pdf(entry, &file, &doc.pdf_sha256)
                .with_context(|| format!("Cannot restore {}", doc.pdf_file))?;
            file.sync_all()?;
            let name = xml_name(&doc.pdf_file);
            if let Ok(mut entry) = zip.by_name(&format!("documents/{name}")) {
                let mut file = File::options()
                    .write(true)
                    .create_new(true)
                    .open(documents.join(&name))?;
                std::io::copy(&mut entry, &mut file)?;
                file.sync_all()?;
            }
        }
    }
    let legacy = stage.path().join("state.json");
    serde_json::to_writer(File::create(&legacy)?, &manifest.state)?;
    let store = Store::open_with(stage.path(), keys)?;
    store.read(|state| {
        ensure!(
            state.secrets.vault.accepts_credentials()
                || !crate::secrets::has_credentials(state)?,
            "The backup has credentials, but the encryption key of this installation is not available. {}",
            state.secrets.vault.problem().unwrap_or_default()
        );
        let mut db = store.db.lock().unwrap_or_else(|error| error.into_inner());
        crate::financial::backup::restore(&mut db, state, manifest.erp)?;
        crate::export::booking::storage::restore(&db, &manifest.booking_exports)?;
        crate::attention::restore(&db, state, &manifest.decisions)
    })?;
    drop(store);
    fs::remove_file(legacy)?;
    fs::rename(stage.path(), dir)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::InvoiceQuery;
    use crate::model::{DocStatus, Document, Integration};
    use serde_json::json;

    #[test]
    fn a_backup_keeps_the_e_invoice_beside_a_pdf() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let store = Store::open(&scratch.path().join("source"))?;
        // The original is kept even when it is too large to be read.
        let xml = vec![b' '; crate::einvoice::MAX_BYTES + 1];
        let doc: Document = serde_json::from_value(json!({
            "id": "a", "org_id": store.org("").id, "type": "invoice", "date": "2026-12-01",
            "provider": "local", "pdf_file": "a.pdf", "created_at": "2026-12-01T00:00:00Z"
        }))?;
        store.store_with_xml(doc, b"%PDF-1.7", Some(&xml)).unwrap();
        let path = scratch.path().join("backup.zip");
        let contents = Contents {
            documents: true,
            settings: true,
            credentials: false,
        };
        backup(&store, &path, contents)?;
        let target = scratch.path().join("target");
        restore(&path, &target)?;
        assert_eq!(fs::read(target.join("documents/a.xml"))?, xml);
        Ok(())
    }

    /// Waits until something reads the pipe, and lets `between` run while the backup waits for it.
    #[cfg(unix)]
    fn during_a_backup(between: impl FnOnce(&Store)) -> Result<Vec<String>> {
        let scratch = tempfile::tempdir()?;
        let store = Store::open(&scratch.path().join("source"))?;
        for id in ["slow", "other"] {
            let doc: Document = serde_json::from_value(json!({
                "id": id, "org_id": store.org("").id, "type": "invoice", "date": "2026-12-01",
                "provider": "local", "pdf_file": format!("{id}.pdf"),
                "created_at": "2026-12-01T00:00:00Z"
            }))?;
            let pdf = format!("%PDF-{id}");
            store.store_document(doc, pdf.as_bytes()).unwrap();
        }
        let slow = store.pdf_path("slow.pdf");
        fs::remove_file(&slow)?;
        let name = std::ffi::CString::new(slow.as_os_str().as_encoded_bytes())?;
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let path = scratch.path().join("backup.zip");
        let contents = Contents {
            documents: true,
            settings: true,
            credentials: false,
        };
        std::thread::scope(|scope| {
            let running = scope.spawn(|| backup(&store, &path, contents));
            // Opening it waits for the reader.
            let mut pipe = File::options().write(true).open(&slow)?;
            between(&store);
            // Another attempt reads a normal file.
            fs::remove_file(&slow)?;
            fs::write(&slow, "%PDF-slow")?;
            pipe.write_all(b"%PDF-slow")?;
            drop(pipe);
            running.join().unwrap()
        })?;
        let target = scratch.path().join("target");
        restore(&path, &target)?;
        let mut names = Store::open(&target)?.read(|state| {
            let names = state.documents.iter().map(|doc| doc.id.clone());
            names.collect::<Vec<_>>()
        });
        names.sort();
        Ok(names)
    }

    #[test]
    #[cfg(unix)]
    fn billcraft_can_be_used_during_a_backup() -> Result<()> {
        let names = during_a_backup(|store| {
            assert!(store.try_read(|_| ()).is_some());
            assert!(store.db.try_lock().is_ok());
        })?;
        assert_eq!(names, ["other", "slow"]);
        Ok(())
    }

    #[test]
    #[cfg(unix)]
    fn an_invoice_can_be_deleted_during_a_backup() -> Result<()> {
        let names = during_a_backup(|store| {
            assert!(store.try_read(|_| ()).is_some(), "the state is locked");
            store
                .update_documents(|state| state.documents.retain(|doc| doc.id != "other"))
                .unwrap();
            store.remove_files("other.pdf");
        })?;
        assert_eq!(names, ["slow"]);
        Ok(())
    }

    #[test]
    fn migrates_pages_and_round_trips_a_selective_backup() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let source = scratch.path().join("source");
        fs::create_dir_all(source.join("documents"))?;
        let pdf = b"%PDF-1.7\noriginal invoice bytes";
        fs::write(source.join("documents/shared.pdf"), pdf)?;
        let legacy = source.join("state.json");
        let docs: Vec<Document> = (0..105)
            .map(|n| {
                serde_json::from_value(json!({
                    "id": format!("invoice-{n:03}"), "type": "invoice", "date": "2026-11-17",
                    "vendor": "Müller", "provider": "plugin", "integration_id": "integration",
                    "pdf_file": "shared.pdf", "pdf_sha256": hex(&Sha256::digest(pdf)),
                    "created_at": "2026-11-17T12:00:00Z"
                }))
                .unwrap()
            })
            .collect();
        let integration: Integration = serde_json::from_value(json!({
            "id": "integration", "name": "Vendor", "kind": "plugin",
            "credentials": {"password": "test-secret"}, "config": {"custom": "test-secret"},
            "created_at": "2026-11-17T12:00:00Z"
        }))?;
        let original = serde_json::to_vec(&State {
            documents: docs,
            integrations: vec![integration],
            ..State::default()
        })?;
        fs::write(&legacy, &original)?;

        let store = Store::open(&source)?;
        assert!(Store::open(&source).is_err());
        assert_eq!(fs::read(&legacy)?, original);
        let org = store.org("");
        let query = InvoiceQuery {
            search: "ÜLL".into(),
            offset: 100,
            ..Default::default()
        };
        let page = store.invoices(&org.id, &query)?;
        assert_eq!(page["total"], 105);
        assert_eq!(page["docs"].as_array().unwrap().len(), 5);
        assert_eq!(store.invoices("other-org", &query)?["total"], 0);
        store.update_documents(|state| state.documents[0].status = DocStatus::Pending)?;
        assert_eq!(store.invoices(&org.id, &query)?["total"], 104);

        let redacted = scratch.path().join("redacted.zip");
        backup(
            &store,
            &redacted,
            Contents {
                documents: true,
                settings: true,
                credentials: false,
            },
        )?;
        let redacted_data = scratch.path().join("redacted");
        restore(&redacted, &redacted_data)?;
        let restored = Store::open(&redacted_data)?;
        assert_eq!(restored.org("").id, org.id);
        restored.read(|state| {
            assert_eq!(state.documents.len(), 105);
            assert_eq!(state.documents[0].status, DocStatus::Pending);
            assert!(state.integrations[0].credentials.password.is_empty());
            assert!(state.integrations[0].config.is_empty());
            assert_eq!(restored.read_pdf(&state.documents[0]).unwrap(), pdf);
        });
        assert!(restore(&redacted, &redacted_data).is_err());

        let settings = scratch.path().join("settings.zip");
        backup(
            &store,
            &settings,
            Contents {
                documents: false,
                settings: true,
                credentials: true,
            },
        )?;
        let settings_data = scratch.path().join("settings");
        restore(&settings, &settings_data)?;
        Store::open(&settings_data)?.read(|state| {
            assert!(state.documents.is_empty());
            assert_eq!(state.integrations[0].credentials.password, "test-secret");
        });
        drop(store);
        assert_eq!(
            Store::open(&source)?.invoices(&org.id, &query)?["total"],
            104
        );
        assert_eq!(fs::read(legacy)?, original);
        Ok(())
    }

    #[test]
    fn backups_keep_the_register_source_of_a_vendor() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("source"))?;
        let org = store.org("").id;
        let mut vendor = crate::model::Vendor::new(&org, "Example Austria GmbH");
        vendor.usual_payment = Some(crate::invoice_details::PaymentMethod::DirectDebit);
        vendor.register_source = Some(serde_json::from_value(json!({
            "source": "Example register", "jurisdiction": "AT", "namespace": "register",
            "id": "17a", "retrieved_at": "2026-12-30T10:00:00Z", "name": "Example GmbH"
        }))?);
        let expected = serde_json::to_value(&vendor)?;
        let doc: Document = serde_json::from_value(json!({
            "id": "inv", "org_id": org, "type": "invoice", "date": "2026-12-01",
            "provider": "local", "vendor_id": vendor.id, "pdf_file": "",
            "created_at": "2026-12-01T00:00:00Z"
        }))?;
        store.update_documents(|state| state.vendors.push(vendor))?;
        store.store_document(doc, b"%PDF-1.7\nunique").ok().unwrap();
        for (name, documents, settings) in [
            ("full", true, true),
            ("documents", true, false),
            ("settings", false, true),
        ] {
            let zip = dir.path().join(format!("{name}.zip"));
            let contents = Contents {
                documents,
                settings,
                credentials: false,
            };
            backup(&store, &zip, contents)?;
            let data = dir.path().join(name);
            restore(&zip, &data)?;
            Store::open(&data)?.read(|state| {
                let vendor = serde_json::to_value(&state.vendors[0]).unwrap();
                assert_eq!(vendor, expected, "{name}");
                assert_eq!(state.vendors[0].changed_register_fields(), ["name"]);
            });
        }
        Ok(())
    }

    #[test]
    fn classification_backup_modes_preserve_relationships_and_safe_patterns() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("source"))?;
        let org = store.org("").id;
        let doc: Document = serde_json::from_value(json!({
            "id":"inv", "org_id":org, "type":"invoice", "date":"2026-12-01", "provider":"local",
            "pdf_file":"", "created_at":"2026-12-01T00:00:00Z"
        }))?;
        store.store_document(doc, b"%PDF-1.7\nunique").ok().unwrap();
        store.update_documents(|s| {
            let g = crate::tags::create_group(s, &org, "Cost center", crate::model::Requirement::Error).unwrap();
            let empty = crate::tags::create_group(s, &org, "Required empty", crate::model::Requirement::Warning).unwrap();
            let a = crate::tags::create_tag(s, &org, "Auto", Some(&g.id)).unwrap();
            let m = crate::tags::create_tag(s, &org, "Manual", Some(&g.id)).unwrap();
            let u = crate::tags::create_tag(s, &org, "Excluded", None).unwrap();
            s.documents[0].tags.automatic = vec![a.id.clone(), u.id.clone()];
            s.documents[0].tags.manual = vec![m.id];
            s.documents[0].tags.excluded = vec![u.id];
            s.documents[0].tags.cleared_groups = vec![empty.id];
            s.documents[0].tags.automatic_sources.insert(a.id, "rule".into());
            // Another required group has no assignment or explicit override at all.
            crate::tags::create_group(s, &org, "Never assigned", crate::model::Requirement::Error).unwrap();
            s.destinations.push(serde_json::from_value(json!({
                "id":"folder", "org_id":org, "type":"filesystem", "enabled":true,
                "fields":{"patternMode":"custom","subPathPattern":format!("{{{{groups.{}}}}}",g.id),"filePattern":"{{invoiceId}}","apiKey":"secret"},
                "created_at":"2026-12-01T00:00:00Z"
            })).unwrap());
        })?;
        let original = store.read(|s| {
            serde_json::to_value(crate::classification::Classification::of(
                crate::tags::Catalog::of(s),
                &s.documents[0],
            ))
            .unwrap()
        });
        let assignments = store.read(|s| s.documents[0].tags.clone());
        for (name, contents) in [
            (
                "full",
                Contents {
                    documents: true,
                    settings: true,
                    credentials: true,
                },
            ),
            (
                "redacted",
                Contents {
                    documents: true,
                    settings: true,
                    credentials: false,
                },
            ),
            (
                "invoices",
                Contents {
                    documents: true,
                    settings: false,
                    credentials: false,
                },
            ),
            (
                "settings",
                Contents {
                    documents: false,
                    settings: true,
                    credentials: false,
                },
            ),
        ] {
            let file = dir.path().join(format!("{name}.zip"));
            backup(&store, &file, contents)?;
            let target = dir.path().join(name);
            restore(&file, &target)?;
            let restored = Store::open(&target)?;
            restored.read(|s| {
                if contents.documents {
                    let c = serde_json::to_value(crate::classification::Classification::of(
                        crate::tags::Catalog::of(s),
                        &s.documents[0],
                    ))
                    .unwrap();
                    assert_eq!(c, original, "{name}");
                    assert_eq!(s.documents[0].tags, assignments, "{name}");
                } else {
                    assert!(s.documents.is_empty());
                }
                if contents.settings {
                    assert_eq!(s.destinations[0].fields["patternMode"], "custom", "{name}");
                    assert_eq!(
                        s.destinations[0].fields["filePattern"], "{{invoiceId}}",
                        "{name}"
                    );
                    if !contents.credentials {
                        assert!(!s.destinations[0].fields.contains_key("apiKey"));
                    }
                }
            });
        }
        Ok(())
    }

    #[test]
    fn a_backup_without_the_choice_to_export_test_invoices_holds_them() {
        let integration = json!({
            "id": "t", "org_id": "org", "name": "Test", "kind": "test",
            "config": {"allow_export": true}, "created_at": "2026-12-01T00:00:00Z"
        });
        let doc = json!({
            "id": "a", "org_id": "org", "type": "invoice", "date": "2026-12-01", "provider": "test",
            "integration_id": "t", "pdf_file": "a.pdf", "created_at": "2026-12-01T00:00:00Z",
            "metadata": {"test_invoice": {"export": true, "expected": {}}}
        });
        let state = State {
            integrations: vec![serde_json::from_value(integration).unwrap()],
            documents: vec![serde_json::from_value(doc).unwrap()],
            ..Default::default()
        };
        let held = |settings, credentials| {
            let contents = Contents {
                documents: true,
                settings,
                credentials,
            };
            crate::test_invoices::held(&selected_state(state.clone(), contents).documents[0])
        };
        assert!(!held(true, true));
        assert!(held(true, false));
        assert!(held(false, false));
    }

    #[test]
    fn enabled_destinations_keep_exporting_after_a_restore_without_credentials() -> Result<()> {
        use crate::export::package;
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("source"))?;
        let org = store.org("").id;
        store.update(|s| {
            for (kind, fields) in [
                ("billcraft-folder", json!({"directoryPath": dir.path()})),
                (
                    "billcraft-email",
                    json!({"recipientEmail": "books@example.test"}),
                ),
                ("filesystem", json!({"directoryPath": dir.path()})),
                ("billcraft-webhook", json!({"url": "https://example.test"})),
            ] {
                package::add_test_destination(
                    s,
                    json!({
                        "id": kind, "org_id": org, "type": kind, "enabled": true,
                        "fields": fields, "created_at": "2026-12-01T00:00:00Z"
                    }),
                );
            }
        });
        let file = dir.path().join("backup.zip");
        let contents = Contents {
            documents: true,
            settings: true,
            credentials: false,
        };
        backup(&store, &file, contents)?;
        let target = dir.path().join("restored");
        restore(&file, &target)?;
        Store::open(&target)?.read(|s| {
            let ready: Vec<_> = s
                .destinations
                .iter()
                .map(|dest| {
                    let (_, manifest) = package::resolve(s, dest).unwrap();
                    (dest.enabled, package::approved(&manifest, dest).is_ok())
                })
                .collect();
            let on = (true, true);
            assert_eq!(ready, [on, on, on, (false, false)]);
        });
        Ok(())
    }

    #[test]
    fn a_backup_from_before_plugins_belonged_to_organizations_can_be_restored() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("source"))?;
        let first = store.org("").id;
        store.update(|state| {
            let mut other = state.organizations[0].clone();
            other.id = "other".into();
            state.organizations.push(other);
            for id in ["used", "unused"] {
                let plugin = json!({
                    "id": id, "name": id, "definition": {"id": id, "configSchema": {
                        "pin": {"type": "string"}, "code": {"type": "password"},
                    }},
                    "updated_at": "2026-12-01T00:00:00Z",
                });
                let plugin = serde_json::from_value(plugin).unwrap();
                state.plugins.every_mut().push(plugin);
            }
            let erp = json!({
                "id": "erp", "name": "erp", "updated_at": "2026-12-01T00:00:00Z",
                "definition": {"id": "erp", "kind": "financial-integration"},
            });
            let erp = serde_json::from_value(erp).unwrap();
            state.plugins.every_mut().push(erp);
            state.integrations.push(
                serde_json::from_value(json!({
                    "id": "portal", "org_id": "other", "name": "Portal", "kind": "plugin",
                    "plugin_id": "used", "config": {"pin": "1", "code": "2"},
                    "created_at": "2026-12-01T00:00:00Z",
                }))
                .unwrap(),
            );
        });
        let contents = Contents {
            documents: true,
            settings: true,
            credentials: true,
        };
        let file = dir.path().join("backup.zip");
        let mut manifest = snapshot(&store, contents)?;
        assert_eq!(manifest.version, VERSION);
        manifest.version = 1;
        manifest.erp.push(serde_json::from_value(json!({
            "org": "other", "id": "connection", "package": "erp", "origin": "https://erp.test",
            "company": "1", "companies": [], "transfers": [],
        }))?);
        assert!(write_zip(&store, &mut File::create(&file)?, &manifest)?);
        let target = dir.path().join("restored");
        restore(&file, &target)?;
        Store::open(&target)?.read(|state| {
            let plugins = state.plugins.every().iter();
            let mut owners: Vec<_> = plugins
                .map(|p| (p.id.as_str(), p.org_id.as_str()))
                .collect();
            let expected = [
                ("erp", "other"),
                ("unused", &first),
                ("unused", "other"),
                ("used", "other"),
            ];
            owners.sort_unstable();
            let mut expected = expected.to_vec();
            expected.sort_unstable();
            assert_eq!(owners, expected);
            let passwords: Vec<_> = state.integrations[0].secret_config.iter().collect();
            assert_eq!(passwords, ["code"]);
        });
        manifest.version = VERSION + 1;
        let newer = dir.path().join("newer.zip");
        assert!(write_zip(&store, &mut File::create(&newer)?, &manifest)?);
        let refused = restore(&newer, &dir.path().join("refused")).unwrap_err();
        assert!(refused.to_string().contains("Unsupported backup version"));
        Ok(())
    }

    #[test]
    fn invoice_only_backups_keep_the_tags_invoices_use() {
        let mut state = State::default();
        let used = crate::tags::create_group(
            &mut state,
            "org",
            "Cost center",
            crate::model::Requirement::Error,
        )
        .unwrap();
        crate::tags::create_group(&mut state, "org", "Unused", Default::default()).unwrap();
        let tag = crate::tags::create_tag(&mut state, "org", "CC-1", Some(&used.id)).unwrap();
        crate::tags::create_tag(&mut state, "org", "Spare", None).unwrap();
        let mut doc: Document = serde_json::from_value(json!({
            "id": "invoice", "org_id": "org", "type": "invoice", "date": "2026-12-01",
            "provider": "local", "pdf_file": "x.pdf", "created_at": "2026-12-01T00:00:00Z"
        }))
        .unwrap();
        doc.tags.automatic.push(tag.id.clone());
        doc.tags.retry_text = Some("unavailable".into());
        doc.tags.awaiting_text = true;
        state.documents.push(doc);
        let mut state = selected_state(
            state,
            Contents {
                documents: true,
                settings: false,
                credentials: false,
            },
        );
        assert_eq!(state.tags.len(), 1);
        assert_eq!(state.tags[0].id, tag.id);
        assert_eq!(state.tag_groups.len(), 1);
        assert_eq!(state.tag_groups[0].id, used.id);
        // A backup that excludes rules keeps invoice classifications when workers resume.
        crate::rules::settle(&mut state, &|_| crate::pdf_text::PdfText::Pending);
        assert_eq!(state.documents[0].tags.automatic, [tag.id]);
    }

    #[test]
    fn refuses_missing_legacy_pdfs_without_switching_storage() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let legacy = scratch.path().join("state.json");
        let state = json!({"documents": [{
            "id": "invoice", "type": "invoice", "date": "2026-11-17", "provider": "local",
            "pdf_file": "missing.pdf", "created_at": "2026-11-17T12:00:00Z"
        }]});
        fs::write(&legacy, serde_json::to_vec(&state)?)?;
        assert!(Store::open(scratch.path()).is_err());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(legacy)?)?,
            state
        );
        fs::write(scratch.path().join("documents/missing.pdf"), b"%PDF-1.7\n")?;
        assert_eq!(
            Store::open(scratch.path())?.read(|state| state.documents.len()),
            1
        );
        Ok(())
    }
}

#[cfg(test)]
mod payment_backup_tests {
    use super::*;
    #[test]
    fn documents_only_does_not_restore_hosted_processing_opt_in() {
        let mut state = State::default();
        crate::store::migrate(&mut state);
        state.organizations[0].payment_ocr = crate::payment::Settings {
            enabled: true,
            key_env: "BC_MISTRAL_EXAMPLE".into(),
            ..Default::default()
        };
        state.organizations[0]
            .ocr_page_usage
            .insert("2026-12".into(), 12);
        let id = state.organizations[0].id.clone();
        state.documents.push(serde_json::from_value(serde_json::json!({"id":"a","org_id":id,"type":"invoice","date":"","provider":"scan","pdf_file":"a.pdf","created_at":"2026-12-01T00:00:00Z","payment_review":{"revision":1,"fields":{"amount":"12.30","reference":null}}})).unwrap());
        let selected = selected_state(
            state,
            Contents {
                documents: true,
                settings: false,
                credentials: false,
            },
        );
        assert!(!selected.organizations[0].payment_ocr.enabled);
        assert!(selected.organizations[0].payment_ocr.key_env.is_empty());
        assert!(selected.organizations[0].ocr_page_usage.is_empty());
        assert_eq!(
            selected.documents[0]
                .payment_review
                .as_ref()
                .unwrap()
                .fields["reference"],
            None
        );
    }
}
