//! Export destinations: folder, webhook, Paperless, sevdesk, Lexware and email.
//! Request shapes match Invoice Radar's, so existing receivers keep working.
use crate::classification::ExportContext;
use crate::model::*;
use crate::store::Store;
use crate::template::{export_path, export_vars, render};
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::time::Duration;

pub const SEVDESK_UPLOAD: &str = "https://my.sevdesk.de/api/v1/Voucher/Factory/uploadTempFile";
pub const SEVDESK_SAVE: &str = "https://my.sevdesk.de/api/v1/Voucher/Factory/saveVoucher";
pub const LEXWARE_VOUCHERS: &str = "https://api.lexware.io/v1/vouchers";
/// Tax rates sevdesk accepts when a rate is worked out from a tax amount.
pub const SEVDESK_TAX_RATES: [f64; 6] = [0.0, 7.0, 10.0, 13.0, 19.0, 20.0];
/// Default subjects of the email destination.
pub const DEFAULT_EMAIL_SUBJECT: &str = "Invoice {{invoiceId}} from {{vendor}}";
pub const DEFAULT_BATCH_SUBJECT: &str = "BillCraft export ({{documentCount}} documents)";

pub const KINDS: &[(&str, &str)] = &[
    ("filesystem", "Folder"),
    ("webhook", "Webhook"),
    ("paperless", "Paperless-ngx"),
    ("sevdesk", "sevdesk"),
    ("lexware", "Lexware Office"),
    ("email", "Email"),
];

fn f(dest: &Destination, key: &str) -> String {
    dest.fields
        .get(key)
        .map(crate::template::value_to_text)
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Does this destination take this document automatically?
pub fn applies(doc: &Document, dest: &Destination, manual: bool) -> bool {
    if !dest.enabled
        || doc.org_id != dest.org_id
        || doc.date.is_empty()
        || doc.status != DocStatus::Accepted
        || doc.deleted_at.is_some()
    {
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

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_default()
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
    let parent = path.parent().context("Export path has no parent folder")?;
    std::fs::create_dir_all(parent)?;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Keep ordinary file creation permissions, subject to the process umask.
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let mut pending = builder.tempfile_in(parent)?;
    pending.write_all(pdf)?;
    pending.as_file().sync_all()?;
    let stem = path
        .file_stem()
        .context("Export path has no filename")?
        .to_string_lossy();
    let id = crate::template::safe_name(document_id);
    let mut candidate = path.to_path_buf();
    let mut collision = 0u64;
    loop {
        match pending.persist_noclobber(&candidate) {
            Ok(_) => return Ok(candidate.display().to_string()),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                pending = error.file;
                if same_pdf(&candidate, pdf) {
                    return Ok(candidate.display().to_string());
                }
                collision += 1;
                let suffix = if collision == 1 {
                    id.clone()
                } else {
                    format!("{id}-{collision}")
                };
                let tail = format!("-{suffix}.pdf");
                // Leave room for the ID, growing counter and extension within a 255-byte component.
                let mut end = stem.len().min(255usize.saturating_sub(tail.len()));
                while !stem.is_char_boundary(end) {
                    end -= 1;
                }
                candidate = parent.join(format!("{}{tail}", &stem[..end]));
            }
            Err(error) => return Err(error.error.into()),
        }
    }
}

/// Send one document to one destination. Returns a reference (path, id) on success.
pub async fn export_one(
    store: &Store,
    doc: &Document,
    dest: &Destination,
    ctx: &ExportContext,
) -> Result<String> {
    let org = &ctx.org;
    let pdf = store.read_pdf(doc).context("The PDF file is missing")?;
    let name = file_name(doc, ctx);
    match dest.kind.as_str() {
        "filesystem" => {
            let dir = f(dest, "directoryPath");
            let base = if dir.is_empty() {
                store.dir.join("exports")
            } else {
                dir.into()
            };
            let rel = export_path(doc, &pattern_for(dest, org), &ctx.classification)?;
            let path = rel.split('/').fold(base, |p, seg| p.join(seg));
            write_folder_pdf(&path, &doc.id, &pdf)
        }
        "webhook" => {
            let url = f(dest, "url");
            let body = json!({
                "id": doc.id,
                "documentId": if doc.invoice_id.is_empty() { &doc.id } else { &doc.invoice_id },
                "type": doc.doc_type,
                "amount": doc.amount,
                "currency": doc.currency,
                "vendor": doc.vendor,
                "date": doc.date,
                "classification": ctx.classification,
                "pdfBase64": base64::engine::general_purpose::STANDARD.encode(&pdf),
            });
            let mut req = client().post(&url).json(&body);
            if let Some(Value::Object(h)) = dest.fields.get("headers") {
                for (k, v) in h {
                    req = req.header(k.as_str(), crate::template::value_to_text(v));
                }
            }
            let resp = req
                .send()
                .await
                .map_err(|e| anyhow!("Request failed: {e}"))?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                bail!(
                    "Webhook answered {status}: {}",
                    text.chars().take(200).collect::<String>()
                );
            }
            Ok(text.chars().take(500).collect())
        }
        "paperless" => {
            let base = f(dest, "url").trim_end_matches('/').to_string();
            let token = f(dest, "apiToken");
            let id = if doc.invoice_id.is_empty() {
                doc.id.clone()
            } else {
                doc.invoice_id.clone()
            };
            let clean = |s: &str| {
                s.chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .collect::<String>()
            };
            let fname = format!("{}-{}.pdf", clean(&doc.vendor), clean(&id));
            let part = reqwest::multipart::Part::bytes(pdf)
                .file_name(fname)
                .mime_str("application/pdf")?;
            let form = reqwest::multipart::Form::new()
                .part("document", part)
                .text("title", format!("{} - {}", doc.vendor, id))
                .text("created", doc.date.clone());
            let resp = client()
                .post(format!("{base}/api/documents/post_document/"))
                .header("Authorization", format!("Token {token}"))
                .header("Accept", "application/json; version=9")
                .multipart(form)
                .send()
                .await
                .map_err(|e| anyhow!("Request failed: {e}"))?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                bail!("Paperless request failed with status {status}: {text}");
            }
            Ok(text.trim_matches('"').to_string())
        }
        "sevdesk" => sevdesk(doc, dest, pdf, &name).await,
        "lexware" => lexware(doc, dest, pdf, &name).await,
        "email" => {
            send_email(
                store,
                std::slice::from_ref(doc),
                dest,
                &HashMap::from([(doc.id.clone(), ctx.clone())]),
            )
            .await
        }
        other => bail!("Unknown destination type {other}"),
    }
}

/// The tax rate for sevdesk: from the tax amount when known (nearest allowed rate within 0.5),
/// else the destination's default rate.
pub fn sevdesk_tax_rate(amount: Option<f64>, tax: Option<f64>, default_rate: f64) -> f64 {
    let fallback = if default_rate.is_finite() && (0.0..=100.0).contains(&default_rate) {
        (default_rate * 100.0).round() / 100.0
    } else {
        0.0
    };
    if tax == Some(0.0) {
        return 0.0;
    }
    let (Some(a), Some(t)) = (amount, tax) else {
        return fallback;
    };
    if !a.is_finite() || a <= t || t < 0.0 {
        return fallback;
    }
    let rate = t / (a - t) * 100.0;
    let nearest = SEVDESK_TAX_RATES.iter().copied().fold(0.0, |best, r| {
        if (r - rate).abs() < (best - rate).abs() {
            r
        } else {
            best
        }
    });
    if (nearest - rate).abs() <= 0.5 {
        nearest
    } else {
        fallback
    }
}

async fn sevdesk(doc: &Document, dest: &Destination, pdf: Vec<u8>, name: &str) -> Result<String> {
    let key = f(dest, "apiKey");
    let ua = "BillCraft";
    let part = reqwest::multipart::Part::bytes(pdf)
        .file_name(name.to_string())
        .mime_str("application/pdf")?;
    let resp = client()
        .post(SEVDESK_UPLOAD)
        .header("Authorization", &key)
        .header("User-Agent", ua)
        .multipart(reqwest::multipart::Form::new().part("file", part))
        .send()
        .await?;
    if resp.status().as_u16() >= 300 {
        let t = resp.text().await.unwrap_or_default();
        bail!(
            "sevdesk upload failed: {}",
            t.chars().take(100).collect::<String>()
        );
    }
    let v: Value = resp.json().await?;
    let filename = v["objects"]["filename"]
        .as_str()
        .ok_or_else(|| anyhow!("sevdesk upload did not return filename"))?
        .to_string();
    let date = chrono::NaiveDate::parse_from_str(&doc.date, "%Y-%m-%d")
        .map(|d| d.format("%d.%m.%Y").to_string())
        .unwrap_or_default();
    let default_rate = dest
        .fields
        .get("defaultTaxRate")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let tax_amount = doc
        .metadata
        .get("taxAmount")
        .and_then(|v| v.as_f64())
        .map(f64::abs);
    let rate = sevdesk_tax_rate(doc.amount, tax_amount, default_rate);
    let mut body = json!({
        "voucher": {
            "objectName": "Voucher", "mapAll": true, "voucherDate": date, "supplier": null,
            "supplierName": doc.vendor, "description": if doc.invoice_id.is_empty() { &doc.id } else { &doc.invoice_id },
            "payDate": null, "status": 50, "taxRule": {"id": "9", "objectName": "TaxRule"},
            "creditDebit": "C", "voucherType": "VOU"
        },
        "voucherPosSave": [{"objectName": "VoucherPos", "mapAll": true, "sumGross": doc.amount.unwrap_or(0.0), "taxRate": rate, "net": false}],
        "voucherPosDelete": null,
        "filename": filename,
    });
    if let Some(c) = &doc.currency {
        if c != "EUR" {
            body["voucher"]["currency"] = json!(c);
            body["voucher"]["propertyForeignCurrencyDeadline"] = json!(date);
        }
    }
    let resp = client()
        .post(SEVDESK_SAVE)
        .header("Authorization", &key)
        .header("User-Agent", ua)
        .json(&body)
        .send()
        .await?;
    let status = resp.status().as_u16();
    if status != 200 && status != 201 {
        let t = resp.text().await.unwrap_or_default();
        bail!(
            "sevdesk voucher creation failed: {}",
            t.chars().take(100).collect::<String>()
        );
    }
    let v: Value = resp.json().await.unwrap_or(Value::Null);
    Ok(v["objects"]["voucher"]["voucherNumber"]
        .as_str()
        .or(v["objects"]["voucher"]["id"].as_str())
        .unwrap_or("created")
        .to_string())
}

/// Lexware voucher type for a document type.
pub fn lexware_type(doc_type: &str) -> &'static str {
    match doc_type {
        "outgoing_invoice" => "salesinvoice",
        "outgoing_credit_note" => "salescreditnote",
        "refund" => "purchasecreditnote",
        _ => "purchaseinvoice",
    }
}

async fn lexware(doc: &Document, dest: &Destination, pdf: Vec<u8>, name: &str) -> Result<String> {
    let key = f(dest, "apiKey");
    let mut body = json!({
        "type": lexware_type(&doc.doc_type),
        "voucherStatus": "unchecked",
        "taxType": "gross",
        "useCollectiveContact": true,
        "voucherNumber": if doc.invoice_id.is_empty() { &doc.id } else { &doc.invoice_id },
        "contactName": doc.vendor,
        "voucherDate": doc.date,
    });
    if let Some(a) = doc.amount {
        body["totalGrossAmount"] = json!(format!("{a:.2}"));
    }
    let resp = client()
        .post(LEXWARE_VOUCHERS)
        .bearer_auth(&key)
        .header("Accept", "application/json")
        .json(&body)
        .send()
        .await?;
    let status = resp.status().as_u16();
    if status != 200 && status != 201 {
        let t = resp.text().await.unwrap_or_default();
        bail!("Lexware voucher creation failed: {t}");
    }
    let v: Value = resp.json().await?;
    let id = v["id"]
        .as_str()
        .ok_or_else(|| anyhow!("Lexware voucher creation did not return voucher ID"))?
        .to_string();
    let part = reqwest::multipart::Part::bytes(pdf)
        .file_name(name.to_string())
        .mime_str("application/pdf")?;
    let resp = client()
        .post(format!("{LEXWARE_VOUCHERS}/{id}/files"))
        .bearer_auth(&key)
        .header("Accept", "application/json")
        .multipart(reqwest::multipart::Form::new().part("file", part))
        .send()
        .await?;
    if resp.status().as_u16() >= 300 {
        let t = resp.text().await.unwrap_or_default();
        bail!("Lexware file upload failed: {t}");
    }
    Ok(id)
}

/// Email one or several documents (several: one message with a ZIP when the destination says so).
pub async fn send_email(
    store: &Store,
    docs: &[Document],
    dest: &Destination,
    contexts: &HashMap<String, ExportContext>,
) -> Result<String> {
    use lettre::message::{header::ContentType, Attachment, MultiPart, SinglePart};
    use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
    let smtp = store.read(|s| s.settings.smtp.clone());
    if smtp.host.is_empty() {
        bail!("Set up the outgoing mail server (SMTP) in Settings first");
    }
    let to = f(dest, "recipientEmail");
    let subject_t = {
        let s = f(dest, "subject");
        if !s.is_empty() {
            s
        } else if docs.len() > 1 {
            DEFAULT_BATCH_SUBJECT.to_string()
        } else {
            DEFAULT_EMAIL_SUBJECT.to_string()
        }
    };
    let mut vars = export_vars(&docs[0]);
    vars["documentCount"] = json!(docs.len());
    let subject = render(&subject_t, &vars);
    let from = if smtp.from.is_empty() {
        smtp.username.clone()
    } else {
        smtp.from.clone()
    };
    let mut multipart = MultiPart::mixed().singlepart(SinglePart::plain(format!(
        "{} document(s) from BillCraft.\n\n{}",
        docs.len(),
        docs.iter()
            .map(|d| format!(
                "- {} {} {} {}",
                d.date,
                d.vendor,
                d.invoice_id,
                d.amount.map(|a| format!("{a:.2}")).unwrap_or_default()
            ))
            .collect::<Vec<_>>()
            .join("\n")
    )));
    if docs.len() > 1 {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            for d in docs {
                let pdf = store.read_pdf(d)?;
                zip.start_file(file_name(d, &contexts[&d.id]), opts)?;
                zip.write_all(&pdf)?;
            }
            zip.finish()?;
        }
        multipart = multipart.singlepart(
            Attachment::new("invoices.zip".into())
                .body(buf.into_inner(), ContentType::parse("application/zip")?),
        );
    } else {
        let pdf = store.read_pdf(&docs[0])?;
        multipart = multipart.singlepart(
            Attachment::new(file_name(&docs[0], &contexts[&docs[0].id]))
                .body(pdf, ContentType::parse("application/pdf")?),
        );
    }
    let email = Message::builder()
        .from(
            from.parse()
                .map_err(|e| anyhow!("Bad sender address: {e}"))?,
        )
        .to(to
            .parse()
            .map_err(|e| anyhow!("Bad recipient address: {e}"))?)
        .subject(subject)
        .multipart(multipart)?;
    let builder = match smtp.security.as_str() {
        "none" => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&smtp.host),
        "starttls" => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&smtp.host)?,
        _ => AsyncSmtpTransport::<Tokio1Executor>::relay(&smtp.host)?,
    };
    let mut builder = builder;
    if smtp.port != 0 {
        builder = builder.port(smtp.port);
    }
    if !smtp.username.is_empty() {
        builder = builder.credentials(lettre::transport::smtp::authentication::Credentials::new(
            smtp.username.clone(),
            smtp.password.clone(),
        ));
    }
    let resp = builder
        .build()
        .send(email)
        .await
        .map_err(|e| anyhow!("Sending failed: {e}"))?;
    Ok(resp.message().collect::<Vec<_>>().join(" "))
}

/// Check a destination's settings without exporting anything.
pub async fn test(dest: &Destination, store: &Store) -> Result<String> {
    match dest.kind.as_str() {
        "filesystem" => {
            let dir = f(dest, "directoryPath");
            let base = if dir.is_empty() {
                store.dir.join("exports")
            } else {
                dir.into()
            };
            std::fs::create_dir_all(&base)?;
            let probe = base.join(".billcraft-test");
            std::fs::write(&probe, b"ok").context("The folder can't be written to")?;
            let _ = std::fs::remove_file(probe);
            Ok(format!("{} can be written to", base.display()))
        }
        "paperless" => {
            let base = f(dest, "url").trim_end_matches('/').to_string();
            let r = client()
                .get(format!("{base}/api/"))
                .header("Authorization", format!("Token {}", f(dest, "apiToken")))
                .header("Accept", "application/json; version=9")
                .timeout(Duration::from_secs(10))
                .send()
                .await
                .map_err(|e| anyhow!("Connection failed: {e}"))?;
            match r.status().as_u16() {
                401 | 403 => bail!("Invalid API token"),
                s if !(200..300).contains(&s) => bail!("Connection failed with status {s}"),
                _ => Ok("Connected".into()),
            }
        }
        "webhook" => {
            if !f(dest, "url").starts_with("http") {
                bail!("The webhook address must start with http:// or https://");
            }
            Ok("Address looks right; it is checked on the first export".into())
        }
        "email" => {
            if !f(dest, "recipientEmail").contains('@') {
                bail!("Enter the address documents are sent to");
            }
            let smtp = store.read(|s| s.settings.smtp.clone());
            if smtp.host.is_empty() {
                bail!("Set up the outgoing mail server (SMTP) in Settings first");
            }
            Ok("Ready".into())
        }
        "sevdesk" | "lexware" => {
            if f(dest, "apiKey").is_empty() {
                bail!("Enter the API key");
            }
            Ok("API key saved; it is checked on the first export".into())
        }
        _ => Ok("Ready".into()),
    }
}

#[cfg(test)]
mod classification_tests {
    use super::*;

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
