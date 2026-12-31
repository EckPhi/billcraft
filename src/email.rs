//! Email integrations: look through IMAP mailboxes for messages with PDF attachments since the
//! start date, 200 messages at a time.
use crate::model::*;
use crate::plugin::Outcome;
use crate::runner::App;
use crate::store::IntakeError;
use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use futures_util::StreamExt;
use mail_parser::{MessageParser, MimeHeaders};
use std::collections::HashSet;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};

/// How many messages are fetched at once.
pub const CHUNK: usize = 200;
/// How long a test of the connection may take.
const TEST_TIME: std::time::Duration = std::time::Duration::from_secs(30);

pub fn tls_config() -> Arc<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .expect("tls versions")
        .with_root_certificates(roots)
        .with_no_client_auth(),
    )
}

pub async fn run(app: Arc<App>, integration: Integration, run_id: String) -> Outcome {
    match run_inner(app.clone(), &integration, &run_id).await {
        Ok((found, new)) => Outcome {
            status: "success".into(),
            message: String::new(),
            found,
            new,
        },
        Err(e) => Outcome {
            status: "failed".into(),
            message: format!("{e:#}"),
            found: 0,
            new: 0,
        },
    }
}

/// Try to sign in to the mailbox; used by "Test connection".
pub async fn test(settings: &EmailSettings) -> Result<Vec<String>> {
    tokio::time::timeout(TEST_TIME, sign_in(settings))
        .await
        .unwrap_or_else(|_| Err(anyhow!("The mail server did not answer in time")))
}

async fn sign_in(settings: &EmailSettings) -> Result<Vec<String>> {
    let host = settings.imap_server.trim().to_string();
    let tcp = tokio::net::TcpStream::connect((host.as_str(), settings.imap_port))
        .await
        .context("Could not reach the mail server")?;
    if settings.tls {
        let connector = tokio_rustls::TlsConnector::from(tls_config());
        let name = rustls::pki_types::ServerName::try_from(host.clone())
            .map_err(|_| anyhow!("Bad server name"))?;
        let stream = connector
            .connect(name, tcp)
            .await
            .context("Secure connection failed")?;
        list(stream, settings).await
    } else {
        list(tcp, settings).await
    }
}

async fn list<S: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug>(
    stream: S,
    s: &EmailSettings,
) -> Result<Vec<String>> {
    let client = async_imap::Client::new(stream);
    let mut session = client
        .login(&s.username, &s.password)
        .await
        .map_err(|e| anyhow!("Sign-in failed: {}", e.0))?;
    let mut names = Vec::new();
    {
        let mut boxes = session.list(Some(""), Some("*")).await?;
        while let Some(Ok(b)) = boxes.next().await {
            names.push(b.name().to_string());
        }
    }
    let _ = session.logout().await;
    Ok(names)
}

async fn run_inner(
    app: Arc<App>,
    integration: &Integration,
    run_id: &str,
) -> Result<(usize, usize)> {
    let settings = integration
        .email
        .clone()
        .ok_or_else(|| anyhow!("The email integration has no mailbox settings"))?;
    app.item_update(&integration.id, |i| i.status = "collecting".into());
    app.item_log(
        &integration.id,
        format!("Connecting to {}", settings.imap_server),
    );
    let host = settings.imap_server.trim().to_string();
    let tcp = tokio::net::TcpStream::connect((host.as_str(), settings.imap_port))
        .await
        .context("Could not reach the mail server")?;
    if settings.tls {
        let connector = tokio_rustls::TlsConnector::from(tls_config());
        let name = rustls::pki_types::ServerName::try_from(host.clone())
            .map_err(|_| anyhow!("Bad server name"))?;
        let stream = connector
            .connect(name, tcp)
            .await
            .context("Secure connection failed")?;
        scan(stream, app, integration, &settings, run_id).await
    } else {
        scan(tcp, app, integration, &settings, run_id).await
    }
}

fn imap_date(ymd: &str) -> String {
    let d = chrono::NaiveDate::parse_from_str(ymd, "%Y-%m-%d")
        .unwrap_or_else(|_| (Utc::now() - chrono::Duration::days(90)).date_naive());
    d.format("%d-%b-%Y").to_string()
}

async fn scan<S: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug>(
    stream: S,
    app: Arc<App>,
    integration: &Integration,
    s: &EmailSettings,
    run_id: &str,
) -> Result<(usize, usize)> {
    let client = async_imap::Client::new(stream);
    let mut session = client
        .login(&s.username, &s.password)
        .await
        .map_err(|e| anyhow!("Sign-in failed: {}", e.0))?;
    let processed: HashSet<String> = integration.processed.iter().cloned().collect();
    let mut newly_processed: Vec<String> = Vec::new();
    let (mut found, mut new) = (0usize, 0usize);
    let skip_before = app.store.org(&integration.org_id).skip_before;
    let since = if s.start_date.is_empty() {
        skip_before.clone()
    } else {
        s.start_date.clone()
    };
    for mailbox in &s.mailboxes {
        if app.stopping() {
            break;
        }
        let mb = match session.select(mailbox).await {
            Ok(m) => m,
            Err(e) => {
                app.item_log(&integration.id, format!("Could not open {mailbox}: {e}"));
                continue;
            }
        };
        let validity = mb.uid_validity.unwrap_or(0);
        let mut query = format!("SINCE {}", imap_date(&since));
        if !s.recipients.is_empty() {
            let ors: Vec<String> = s
                .recipients
                .iter()
                .map(|r| format!("TO \"{}\"", r.replace('"', "")))
                .collect();
            let mut q = ors[0].clone();
            for o in &ors[1..] {
                q = format!("OR {q} {o}");
            }
            query = format!("{query} {q}");
        }
        let mut uids: Vec<u32> = session.uid_search(&query).await?.into_iter().collect();
        uids.sort_unstable();
        app.item_log(
            &integration.id,
            format!(
                "{mailbox}: {} message(s) since {}",
                uids.len(),
                imap_date(&since)
            ),
        );
        let todo: Vec<u32> = uids
            .into_iter()
            .filter(|u| !processed.contains(&format!("{mailbox}:{validity}:{u}")))
            .collect();
        for chunk in todo.chunks(CHUNK) {
            if app.stopping() {
                break;
            }
            let set = chunk
                .iter()
                .map(|u| u.to_string())
                .collect::<Vec<_>>()
                .join(",");
            let mut candidates: Vec<u32> = Vec::new();
            {
                let mut fetches = session.uid_fetch(&set, "(UID BODYSTRUCTURE)").await?;
                while let Some(item) = fetches.next().await {
                    let Ok(f) = item else { continue };
                    let Some(uid) = f.uid else { continue };
                    let structure = f.bodystructure().map(|b| format!("{b:?}"));
                    if structure.is_some_and(|parts| can_have_invoice(&parts)) {
                        candidates.push(uid);
                    }
                }
            }
            for uid in chunk {
                newly_processed.push(format!("{mailbox}:{validity}:{uid}"));
            }
            for uid in candidates {
                let mut bodies = session.uid_fetch(uid.to_string(), "BODY.PEEK[]").await?;
                let mut raw: Option<Vec<u8>> = None;
                while let Some(item) = bodies.next().await {
                    if let Ok(f) = item {
                        if let Some(b) = f.body() {
                            raw = Some(b.to_vec());
                        }
                    }
                }
                drop(bodies);
                let Some(raw) = raw else { continue };
                let (f, n) = save_message(&app, integration, &raw, run_id);
                found += f;
                new += n;
                app.item_update(&integration.id, |i| {
                    i.found += f;
                    i.new += n;
                });
            }
        }
    }
    let _ = session.logout().await;
    let id = integration.id.clone();
    app.store.update(|st| {
        if let Some(i) = st.integrations.iter_mut().find(|i| i.id == id) {
            i.processed.extend(newly_processed);
            let len = i.processed.len();
            if len > 50_000 {
                i.processed.drain(0..len - 50_000);
            }
        }
    });
    Ok((found, new))
}

/// Whether the server's description of a message names a PDF or an XML file. Office files have "xml"
/// inside their type, but are not wanted.
fn can_have_invoice(parts: &str) -> bool {
    let parts = parts.to_lowercase();
    ["pdf", "\"xml\"", ".xml"]
        .iter()
        .any(|name| parts.contains(name))
}

fn is_pdf_type(ct: &str) -> bool {
    matches!(
        ct,
        "application/pdf" | "application/x-pdf" | "application/acrobat" | "application/vnd.pdf"
    )
}

pub(crate) fn sender_address(value: &str) -> Option<String> {
    let address: lettre::Address = value.trim().parse().ok()?;
    Some(address.to_string().to_ascii_lowercase())
}

fn unique_match(mut vendors: impl Iterator<Item = Vendor>) -> Result<Option<Vendor>, ()> {
    let first = vendors.next();
    if vendors.next().is_some() {
        return Err(());
    }
    Ok(first)
}

pub(crate) fn assign_vendor(state: &State, doc: &mut Document) {
    let Some(address) = doc
        .email
        .as_ref()
        .and_then(|email| sender_address(&email.from_address))
    else {
        return;
    };
    let domain = address
        .rsplit_once('@')
        .map(|(_, domain)| domain)
        .unwrap_or_default();
    let vendors = state.vendors.iter().filter(|v| v.org_id == doc.org_id);
    let exact = unique_match(
        vendors
            .clone()
            .filter(|v| {
                v.sender_addresses
                    .iter()
                    .any(|entry| entry.eq_ignore_ascii_case(&address))
            })
            .cloned(),
    );
    let resolved = match exact {
        Ok(None) => unique_match(
            vendors
                .filter(|v| {
                    v.domains
                        .iter()
                        .any(|entry| entry.eq_ignore_ascii_case(domain))
                })
                .cloned(),
        ),
        other => other,
    };
    match resolved {
        Ok(Some(vendor)) => {
            doc.vendor_id = Some(vendor.id);
            doc.vendor = vendor.name;
            doc.status = match vendor.acceptance {
                Acceptance::ManualReview | Acceptance::AutoAccepted => DocStatus::Pending,
                Acceptance::Ignored => DocStatus::Ignored,
            };
            if vendor.acceptance == Acceptance::AutoAccepted {
                // Accepted once the PDF text shows that it is an invoice, and its IBAN is compared.
                crate::mail_check::auto_accept(doc, crate::iban_check::Comparison::Unknown);
            }
        }
        Err(()) => {
            doc.metadata
                .insert("vendor_match_ambiguous".into(), true.into());
        }
        Ok(None) => {}
    }
}

/// The log line for an attachment that is already saved.
fn skipped(name: &str, prior: &Document) -> String {
    let name = if name.is_empty() {
        "an attachment"
    } else {
        name
    };
    let mut line = format!(
        "Skipped {name}: the same file is already saved as {}",
        prior.label()
    );
    if !prior.vendor.is_empty() {
        line += &format!(" from {}", prior.vendor);
    }
    line += &format!(" ({}, ID {})", prior.date, prior.id);
    if prior.deleted_at.is_some() {
        line += ", in the trash";
    }
    line
}

/// The bytes of an attachment as they were sent. The parser turns text into UTF-8, which would no
/// longer fit the encoding that an XML file names.
fn sent_bytes<'a>(raw: &'a [u8], part: &'a mail_parser::MessagePart) -> std::borrow::Cow<'a, [u8]> {
    use mail_parser::{decoders, Encoding, PartType};
    let body = raw.get(part.offset_body as usize..part.offset_end as usize);
    let decoded = match (&part.body, body) {
        (PartType::Text(_) | PartType::Html(_), Some(body)) => match part.encoding {
            Encoding::None => Some(body.to_vec()),
            Encoding::QuotedPrintable => decoders::quoted_printable::quoted_printable_decode(body),
            Encoding::Base64 => decoders::base64::base64_decode(body),
        },
        _ => None,
    };
    decoded.map_or_else(|| part.contents().into(), Into::into)
}

/// Turn every PDF and e-invoice attachment of a message into a document. Returns (found, new).
pub(crate) fn save_message(
    app: &Arc<App>,
    integration: &Integration,
    raw: &[u8],
    run_id: &str,
) -> (usize, usize) {
    let Some(msg) = MessageParser::default().parse(raw) else {
        return (0, 0);
    };
    let from = msg.from().and_then(|addresses| {
        let mut senders = addresses.iter();
        let first = senders.next();
        if senders.next().is_some() {
            None
        } else {
            first
        }
    });
    let from_name = from.and_then(|a| a.name()).unwrap_or("").to_string();
    let from_address = from.and_then(|a| a.address()).unwrap_or("").to_lowercase();
    let to = msg
        .to()
        .and_then(|a| a.first())
        .and_then(|a| a.address())
        .unwrap_or("")
        .to_string();
    let subject = msg.subject().unwrap_or("").to_string();
    let message_id = msg.message_id().unwrap_or("").to_string();
    let date = msg
        .date()
        .and_then(|d| chrono::DateTime::parse_from_rfc3339(&d.to_rfc3339()).ok())
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
    let skip_before = app.store.org(&integration.org_id).skip_before;
    if !skip_before.is_empty() && date < skip_before {
        return (0, 0);
    }
    let mut files = Vec::new();
    for part in msg.attachments() {
        let ct = part
            .content_type()
            .map(|c| format!("{}/{}", c.ctype(), c.subtype().unwrap_or("")).to_lowercase())
            .unwrap_or_default();
        let name = part.attachment_name().unwrap_or("").to_string();
        if is_pdf_type(&ct) || name.to_lowercase().ends_with(".pdf") {
            if part.contents().starts_with(b"%PDF") {
                files.push((name, part.contents().to_vec()));
            }
        } else if matches!(ct.as_str(), "application/xml" | "text/xml")
            || crate::einvoice::is_xml_name(&name)
        {
            let name = Some(name).filter(|name| !name.is_empty());
            files.push((
                name.unwrap_or_else(|| "e-invoice.xml".into()),
                sent_bytes(raw, part).into_owned(),
            ));
        }
    }
    let (documents, problems) = crate::einvoice::intake(files, true);
    for (name, error) in problems {
        app.item_log(
            &integration.id,
            format!("Could not read the e-invoice {name} from {from_address} ({subject}): {error}"),
        );
    }
    let (found, mut new) = (documents.len(), 0);
    for crate::einvoice::Intake { name, pdf, xml } in documents {
        let doc = Document {
            id: new_id(),
            org_id: integration.org_id.clone(),
            doc_type: "invoice".into(),
            date: date.clone(),
            vendor: String::new(),
            vendor_id: None,
            invoice_id: String::new(),
            amount: None,
            currency: None,
            note: String::new(),
            provider: "email".into(),
            integration_id: Some(integration.id.clone()),
            status: DocStatus::Pending,
            created_at: Utc::now(),
            deleted_at: None,
            exported_at: None,
            pdf_file: String::new(),
            pdf_sha256: String::new(),
            invoice_details: Default::default(),
            payment_review: None,
            email: Some(EmailMeta {
                from_name: from_name.clone(),
                from_address: from_address.clone(),
                to: to.clone(),
                subject: subject.clone(),
                message_id: message_id.clone(),
                forwarded_by: None,
                check: Some(Default::default()),
            }),
            metadata: file_metadata(&name),
            exports: Default::default(),
            run_id: Some(run_id.to_string()),
            tags: Default::default(),
            type_check: None,
        };
        let line = match app.store.store_with_xml(doc, &pdf, xml.as_deref()) {
            Ok(saved) => {
                new += 1;
                let sender = if saved.vendor.is_empty() {
                    &from_address
                } else {
                    &saved.vendor
                };
                format!("New document from {sender} ({subject})")
            }
            Err(IntakeError::Duplicate { id, .. }) => app.store.read(|state| {
                let prior = state.documents.iter().find(|doc| doc.id == id);
                prior.map_or_else(String::new, |prior| skipped(&name, prior))
            }),
            Err(IntakeError::Storage(error)) => {
                format!("Could not save an attachment ({name}): {error}")
            }
        };
        if !line.is_empty() {
            app.item_log(&integration.id, line);
        }
    }
    (found, new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn messages_with_a_pdf_or_an_xml_file_are_fetched() {
        use async_imap::imap_proto::{parser::parse_response, AttributeValue, Response};
        let wanted = |kind: &str, name: &str| {
            let line = format!(
                "* 1 FETCH (UID 1 BODYSTRUCTURE ((\"TEXT\" \"PLAIN\" (\"CHARSET\" \"utf-8\") NIL NIL \"7BIT\" 5 1 NIL NIL NIL NIL)\
                 ({kind} (\"NAME\" \"{name}\") NIL NIL \"BASE64\" 900 NIL NIL NIL NIL) \"MIXED\" NIL NIL NIL NIL))\r\n"
            );
            let Ok((_, Response::Fetch(_, values))) = parse_response(line.as_bytes()) else {
                panic!("{line}");
            };
            let parts = values.iter().find_map(|value| match value {
                AttributeValue::BodyStructure(parts) => Some(format!("{parts:?}")),
                _ => None,
            });
            can_have_invoice(&parts.unwrap())
        };
        assert!(wanted("\"APPLICATION\" \"PDF\"", "a"));
        assert!(wanted("\"APPLICATION\" \"XML\"", "xrechnung"));
        assert!(wanted("\"APPLICATION\" \"OCTET-STREAM\"", "XRechnung.XML"));
        assert!(!wanted(
            "\"APPLICATION\" \"vnd.openxmlformats-officedocument.wordprocessingml.document\"",
            "a.docx"
        ));
        assert!(!wanted("\"IMAGE\" \"PNG\"", "logo.png"));
    }

    #[test]
    fn exact_sender_precedes_domain_and_ambiguity_stays_pending() {
        let mut exact = Vendor::new("one", "Exact");
        exact.sender_addresses = vec!["billing@example.com".into()];
        exact.acceptance = Acceptance::AutoAccepted;
        let mut domain = Vendor::new("one", "Domain");
        domain.domains = vec!["example.com".into()];
        domain.acceptance = Acceptance::Ignored;
        let mut other = exact.clone();
        other.org_id = "two".into();
        let mut state = State {
            vendors: vec![domain.clone(), other, exact.clone()],
            ..State::default()
        };
        let collect = |state: &State, from: &str| {
            let mut doc: Document = serde_json::from_value(json!({
                "id": "invoice", "org_id": "one", "type": "invoice", "date": "2026-12-01",
                "provider": "email", "status": "pending", "pdf_file": "", "created_at": "2026-12-01T00:00:00Z",
                "email": {"from_name": "Exact", "from_address": from, "to": "", "subject": "", "message_id": ""}
            })).unwrap();
            assign_vendor(state, &mut doc);
            doc
        };
        let invoice = collect(&state, " Billing@EXAMPLE.COM ");
        assert_eq!(invoice.vendor_id, Some(exact.id.clone()));
        assert_eq!(invoice.status, DocStatus::Pending);
        let check = invoice.email.unwrap().check.unwrap();
        assert!(
            check.auto_accept,
            "Accepted once it is known to be an invoice"
        );
        let invoice = collect(&state, "other@example.com");
        assert_eq!(invoice.vendor_id, Some(domain.id));
        assert_eq!(invoice.status, DocStatus::Ignored);
        let invoice = collect(&state, "contact@unmatched.example");
        assert_eq!(invoice.vendor_id, None);
        assert_eq!(invoice.status, DocStatus::Pending);

        let mut conflicting = Vendor::new("one", "Conflicting");
        conflicting.sender_addresses = exact.sender_addresses.clone();
        conflicting.domains = domain.domains.clone();
        state.vendors.push(conflicting);
        for address in ["billing@example.com", "other@example.com"] {
            let invoice = collect(&state, address);
            assert_eq!(invoice.vendor_id, None);
            assert_eq!(invoice.status, DocStatus::Pending);
            assert_eq!(invoice.metadata["vendor_match_ambiguous"], true);
        }
    }

    /// Receives one message with one PDF and returns (found, new).
    fn receive(app: &Arc<App>, integration: &Integration, name: &str, pdf: &str) -> (usize, usize) {
        let raw = format!(
            "From: billing@example.com\r\nSubject: Your invoice\r\n\
             Date: Tue, 01 Dec 2026 10:00:00 +0000\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=B\r\n\r\n--B\r\nContent-Type: text/plain\r\n\r\n\
             Hello\r\n--B\r\nContent-Type: application/pdf; name=\"{name}\"\r\n\
             Content-Disposition: attachment; filename=\"{name}\"\r\n\r\n%PDF-1.7 {pdf}\r\n--B--\r\n"
        );
        save_message(app, integration, raw.as_bytes(), "run")
    }

    #[test]
    fn attachments_with_the_same_name_are_different_invoices() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::store::Store::open(directory.path()).unwrap());
        let (app, _events) = App::new(store.clone(), true);
        let integration: Integration = serde_json::from_value(json!({
            "id": "mail", "org_id": store.org("").id, "kind": "email", "name": "Mail",
            "created_at": "2026-12-01T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(receive(&app, &integration, "invoice.pdf", "one"), (1, 1));
        assert_eq!(receive(&app, &integration, "invoice.pdf", "two"), (1, 1));
        assert_eq!(receive(&app, &integration, "other.pdf", "two"), (1, 0));
        store.read(|state| {
            assert_eq!(state.documents.len(), 2);
            for doc in &state.documents {
                assert_eq!(doc.invoice_id, "", "A file name is not an invoice number");
                assert_eq!(doc.metadata["file_name"], "invoice.pdf");
            }
        });
    }

    #[test]
    fn a_skipped_attachment_names_the_saved_invoice() {
        let mut doc: Document = serde_json::from_value(json!({
            "id": "a1", "org_id": "one", "type": "invoice", "date": "2026-12-01", "vendor": "Acme",
            "provider": "email", "pdf_file": "", "created_at": "2026-12-01T00:00:00Z",
            "metadata": {"file_name": "invoice.pdf"}
        }))
        .unwrap();
        assert_eq!(
            skipped("copy.pdf", &doc),
            "Skipped copy.pdf: the same file is already saved as invoice.pdf from Acme (2026-12-01, ID a1)"
        );
        doc.invoice_id = "R-7".into();
        doc.vendor.clear();
        doc.deleted_at = Some(Utc::now());
        assert_eq!(
            skipped("", &doc),
            "Skipped an attachment: the same file is already saved as R-7 (2026-12-01, ID a1), in the trash"
        );
    }
}
