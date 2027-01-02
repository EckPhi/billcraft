//! Email integrations: look through IMAP mailboxes for messages with invoices since the start date,
//! 200 messages at a time.
use crate::model::*;
use crate::plugin::Outcome;
use crate::runner::App;
use crate::store::IntakeError;
use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use futures_util::StreamExt;
use mail_parser::{MessageParser, MimeHeaders};
use regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use tokio::io::{AsyncRead, AsyncWrite};

/// How many messages are fetched at once.
pub const CHUNK: usize = 200;
/// The beginning of an email, with its text in nearly all cases.
const PREVIEW: &str = "BODY.PEEK[]<0.32768>";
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
    let connect = || async {
        tokio::net::TcpStream::connect((host.as_str(), settings.imap_port))
            .await
            .context("Could not reach the mail server")
    };
    if settings.tls {
        let connector = tokio_rustls::TlsConnector::from(tls_config());
        let name = rustls::pki_types::ServerName::try_from(host.clone())
            .map_err(|_| anyhow!("Bad server name"))?;
        let connect = || async {
            let stream = connector.connect(name.clone(), connect().await?);
            stream.await.context("Secure connection failed")
        };
        read_all(connect, &app, integration, &settings, run_id).await
    } else {
        read_all(connect, &app, integration, &settings, run_id).await
    }
}

/// Emails that a person wants to be read again.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ReadAgain {
    /// YYYY-MM-DD
    pub since: String,
    /// The mailboxes whose emails are in `left`.
    pub listed: Vec<String>,
    /// The emails that are still to be read, as in `Integration::processed`.
    pub left: Vec<String>,
}

/// What one run has done so far, also over a second connection.
#[derive(Default)]
struct Progress {
    found: usize,
    new: usize,
    /// Emails whose description could not be read. They are read completely.
    without_description: HashSet<String>,
    /// Why the run is not a success, although it went on with the rest.
    problem: Option<String>,
}

/// Reads the mailboxes. After an answer that can't be read, the connection is of no use any more, so
/// the rest needs a new one.
pub(crate) async fn read_all<S, F>(
    connect: impl Fn() -> F,
    app: &Arc<App>,
    integration: &Integration,
    settings: &EmailSettings,
    run_id: &str,
) -> Result<(usize, usize)>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug,
    F: std::future::Future<Output = Result<S>>,
{
    let mut progress = Progress::default();
    loop {
        let known = progress.without_description.len();
        // The second connection tries again what failed on the first one.
        progress.problem = None;
        let stream = connect().await?;
        let result = scan(stream, app, integration, settings, run_id, &mut progress).await;
        match result {
            Err(_) if progress.without_description.len() > known && !app.stopping() => {
                app.item_log(
                    &integration.id,
                    "The mail server described an email in a way that BillCraft can't read. Connecting again to read these emails completely".into(),
                );
            }
            Err(error) => return Err(error),
            Ok(()) => {
                return match progress.problem {
                    Some(problem) => Err(anyhow!(problem)),
                    None => Ok((progress.found, progress.new)),
                };
            }
        }
    }
}

fn imap_date(ymd: &str) -> String {
    let d = chrono::NaiveDate::parse_from_str(ymd, "%Y-%m-%d")
        .unwrap_or_else(|_| (Utc::now() - chrono::Duration::days(90)).date_naive());
    d.format("%d-%b-%Y").to_string()
}

async fn scan<S: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug>(
    stream: S,
    app: &Arc<App>,
    integration: &Integration,
    s: &EmailSettings,
    run_id: &str,
    progress: &mut Progress,
) -> Result<()> {
    let client = async_imap::Client::new(stream);
    let mut session = client
        .login(&s.username, &s.password)
        .await
        .map_err(|e| anyhow!("Sign-in failed: {}", e.0))?;
    let update = |change: &mut dyn FnMut(&mut Integration)| {
        app.store.update(|st| {
            let mut integrations = st.integrations.iter_mut();
            if let Some(i) = integrations.find(|i| i.id == integration.id) {
                change(i);
            }
        });
    };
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
        let Some(mut uids) = find(&mut session, &search(&since, &s.recipients)).await? else {
            progress.problem = Some(format!("The mail server could not search {mailbox}"));
            continue;
        };
        app.item_log(
            &integration.id,
            format!(
                "{mailbox}: {} message(s) since {}",
                uids.len(),
                imap_date(&since)
            ),
        );
        let key = |uid: &u32| format!("{mailbox}:{validity}:{uid}");
        let (mut processed, mut again) = (HashSet::new(), None);
        update(&mut |i| {
            processed = i.processed.iter().cloned().collect();
            again.clone_from(&i.read_again);
        });
        uids.retain(|uid| !processed.contains(&key(uid)));
        if let Some(again) = again {
            let query = search(&again.since, &s.recipients);
            if let Some(mut older) = find(&mut session, &query).await? {
                if again.listed.contains(mailbox) {
                    older.retain(|uid| again.left.contains(&key(uid)));
                }
                app.item_log(
                    &integration.id,
                    format!(
                        "{mailbox}: reading {} message(s) since {} again",
                        older.len(),
                        imap_date(&again.since)
                    ),
                );
                update(&mut |i| {
                    let Some(again) = &mut i.read_again else {
                        return;
                    };
                    // Also forgets the emails that are gone from this mailbox.
                    again
                        .left
                        .retain(|key| key.rsplitn(3, ':').last() != Some(mailbox.as_str()));
                    again.left.extend(older.iter().map(key));
                    if !again.listed.contains(mailbox) {
                        again.listed.push(mailbox.clone());
                    }
                });
                uids.extend(older);
            } else {
                progress.problem = Some(format!("The mail server could not search {mailbox}"));
            }
        }
        let todo: Vec<u32> = uids.into_iter().collect();
        for chunk in todo.chunks(CHUNK) {
            if app.stopping() {
                break;
            }
            let mut done = Vec::new();
            let describe = !chunk
                .iter()
                .any(|uid| progress.without_description.contains(&key(uid)));
            let parts = match describe {
                true => descriptions(&mut session, chunk).await,
                false => Ok(HashMap::new()),
            };
            if parts.as_ref().is_err_and(unreadable) {
                progress.without_description.extend(chunk.iter().map(key));
            }
            let mut chunk = Chunk {
                parts: parts?,
                uids: chunk,
                done: &mut done,
            };
            let result = chunk.read(&mut session, app, integration, run_id, progress);
            let result = result.await;
            // What was read stays read, also if the connection is lost now.
            let done: HashSet<String> = done.iter().map(key).collect();
            update(&mut |i| {
                let known: HashSet<String> = i.processed.iter().cloned().collect();
                i.processed.extend(done.difference(&known).cloned());
                let len = i.processed.len();
                if len > 50_000 {
                    i.processed.drain(0..len - 50_000);
                }
                if let Some(again) = &mut i.read_again {
                    again.left.retain(|key| !done.contains(key));
                }
            });
            result?;
        }
    }
    let _ = session.logout().await;
    update(&mut |i| {
        let complete = i.read_again.as_ref().is_some_and(|again| {
            again.left.is_empty() && s.mailboxes.iter().all(|name| again.listed.contains(name))
        });
        if complete {
            i.read_again = None;
        }
    });
    Ok(())
}

/// The emails that a search finds. `None` if the server refuses it. The search of the library takes
/// that for an empty mailbox.
async fn find<S: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug>(
    session: &mut async_imap::Session<S>,
    query: &str,
) -> Result<Option<BTreeSet<u32>>> {
    use async_imap::imap_proto::{MailboxDatum, Response, Status};
    let id = session.run_command(format!("UID SEARCH {query}")).await?;
    let mut uids = BTreeSet::new();
    while let Some(response) = session.read_response().await {
        match response?.parsed() {
            Response::MailboxData(MailboxDatum::Search(found)) => uids.extend(found),
            Response::Done { tag, status, .. } if *tag == id => {
                return Ok((*status == Status::Ok).then_some(uids));
            }
            _ => {}
        }
    }
    Err(anyhow!("The connection to the mail server was lost"))
}

/// The search for emails since a date to these recipients (empty: all).
fn search(since: &str, recipients: &[String]) -> String {
    let mut query = format!("SINCE {}", imap_date(since));
    let mut to = recipients
        .iter()
        .map(|r| format!("TO \"{}\"", r.replace('"', "")));
    if let Some(first) = to.next() {
        let any = to.fold(first, |any, next| format!("OR {any} {next}"));
        query = format!("{query} {any}");
    }
    query
}

type Mails = HashMap<u32, Vec<u8>>;

/// Fetches emails without marking them as read. One that the server does not return is missing.
async fn fetch<S: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug>(
    session: &mut async_imap::Session<S>,
    uids: &[u32],
    part: &str,
) -> Result<Mails> {
    let mut mails = Mails::new();
    if uids.is_empty() {
        return Ok(mails);
    }
    let mut items = session
        .uid_fetch(uid_set(uids), format!("(UID {part})"))
        .await?;
    while let Some(item) = items.next().await {
        let item = item?;
        if let (Some(uid), Some(body)) = (item.uid, item.body()) {
            mails.insert(uid, body.to_vec());
        }
    }
    Ok(mails)
}

fn uid_set(uids: &[u32]) -> String {
    let uids: Vec<String> = uids.iter().map(u32::to_string).collect();
    uids.join(",")
}

/// The server's description of the parts of each email.
async fn descriptions<S: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug>(
    session: &mut async_imap::Session<S>,
    uids: &[u32],
) -> Result<HashMap<u32, String>> {
    let mut parts = HashMap::new();
    let mut items = session
        .uid_fetch(uid_set(uids), "(UID BODYSTRUCTURE)")
        .await?;
    while let Some(item) = items.next().await {
        let item = item?;
        if let (Some(uid), Some(structure)) = (item.uid, item.bodystructure()) {
            parts.insert(uid, decoded(&format!("{structure:?}")));
        }
    }
    Ok(parts)
}

/// Whether the parser did not understand the server, unlike a connection that was lost.
fn unreadable(error: &anyhow::Error) -> bool {
    format!("{error:#}").contains("during parsing")
}

/// Names of files are often written as "=?utf-8?B?…?=".
fn decoded(parts: &str) -> String {
    static WORD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)=\?[^?\s]+\?[bq]\?[^?\s]*\?=(?:\s+=\?[^?\s]+\?[bq]\?[^?\s]*\?=)*")
            .expect("encoded word")
    });
    WORD.replace_all(parts, |word: &regex::Captures| {
        let header = format!("Subject: {}\r\n\r\n", &word[0]);
        let mail = MessageParser::default().parse(header.as_bytes());
        let name = mail.as_ref().and_then(|mail| mail.subject());
        name.unwrap_or(&word[0]).to_owned()
    })
    .into_owned()
}

/// Some emails of a mailbox.
struct Chunk<'a> {
    uids: &'a [u32],
    /// Their descriptions. An email without one is read completely.
    parts: HashMap<u32, String>,
    /// The emails that were read. The next run tries the others again.
    done: &'a mut Vec<u32>,
}

impl Chunk<'_> {
    /// Reads the emails and saves their invoices.
    async fn read<S: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug>(
        &mut self,
        session: &mut async_imap::Session<S>,
        app: &Arc<App>,
        integration: &Integration,
        run_id: &str,
        progress: &mut Progress,
    ) -> Result<()> {
        let parts = &self.parts;
        let (files, others): (Vec<u32>, Vec<u32>) = self.uids.iter().partition(|uid| {
            parts
                .get(uid)
                .is_none_or(|parts| can_have_invoice(parts) || names_invoice_file(parts))
        });
        // The beginning of the others tells whether they point to an invoice.
        let previews = fetch(session, &others, PREVIEW).await?;
        let mut unread = 0;
        for uid in files.iter().chain(&others) {
            if app.stopping() {
                break;
            }
            let preview = previews.get(uid);
            // Most emails with images only have a logo, so they are not read completely.
            let photo = |preview: &[u8]| {
                parts.get(uid).is_some_and(|parts| has_photo(parts))
                    && MessageParser::default()
                        .parse(preview)
                        .is_some_and(|mail| crate::missed_mail::points_to_invoice(&mail))
            };
            let raw = match preview {
                Some(preview) if !photo(preview) => Some(preview.clone()),
                Some(_) | None => fetch(session, &[*uid], "BODY.PEEK[]").await?.remove(uid),
            };
            let Some(raw) = raw else {
                unread += 1;
                continue;
            };
            let (f, n, saved) = save_message(app, integration, &raw, run_id);
            progress.found += f;
            progress.new += n;
            app.item_update(&integration.id, |i| {
                i.found += f;
                i.new += n;
            });
            if saved {
                self.done.push(*uid);
            } else {
                progress.problem = Some(
                    "An invoice from an email could not be saved. The next run tries again".into(),
                );
            }
        }
        if unread > 0 {
            app.item_log(
                &integration.id,
                format!(
                    "The mail server did not return {unread} message(s). The next run tries again."
                ),
            );
        }
        Ok(())
    }
}

/// Whether a file is named like an invoice. It can come after the beginning of the email.
fn names_invoice_file(parts: &str) -> bool {
    parts
        .split('"')
        .any(|name| name.contains('.') && crate::missed_mail::names_invoice(name))
}

/// Whether the server's description of a message names a PDF or an XML file. Office files have "xml"
/// inside their type, but are not wanted.
fn can_have_invoice(parts: &str) -> bool {
    let parts = parts.to_lowercase();
    ["pdf", "\"xml\"", ".xml"]
        .iter()
        .any(|name| parts.contains(name))
}

/// Whether an image is attached that can be a photo of an invoice.
fn has_photo(parts: &str) -> bool {
    let parts = parts.to_lowercase();
    ["\"image\"", ".jpg", ".jpeg", ".png"]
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

fn unique_match<'a>(
    mut vendors: impl Iterator<Item = &'a Vendor>,
) -> Result<Option<&'a Vendor>, ()> {
    let first = vendors.next();
    if vendors.next().is_some() {
        return Err(());
    }
    Ok(first)
}

/// The vendor that an email comes from. `Err` if several vendors have this sender.
pub(crate) fn vendor_of<'a>(
    state: &'a State,
    org: &str,
    from: &str,
) -> Result<Option<&'a Vendor>, ()> {
    let Some(address) = sender_address(from) else {
        return Ok(None);
    };
    let domain = address
        .rsplit_once('@')
        .map(|(_, domain)| domain)
        .unwrap_or_default();
    let vendors = state.vendors.iter().filter(|v| v.org_id == org);
    let exact = unique_match(vendors.clone().filter(|v| {
        v.sender_addresses
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(&address))
    }));
    match exact {
        Ok(None) => unique_match(vendors.filter(|v| {
            v.domains
                .iter()
                .any(|entry| entry.eq_ignore_ascii_case(domain))
        })),
        other => other,
    }
}

/// Whether a mail server on the way reported that the sender address is probably forged. SPF alone
/// says little, because it also fails for forwarded emails. A passed check is no proof, because
/// anyone can write this header.
fn reported_forged(msg: &mail_parser::Message) -> bool {
    let raw = msg.headers_raw();
    let mut reports = raw.filter(|(name, _)| name.eq_ignore_ascii_case("Authentication-Results"));
    reports.any(|(_, value)| {
        let value = value.to_ascii_lowercase();
        // "dkim=fail (reason)". The name of the server comes first, without a result.
        let results = |method: &str| -> Vec<String> {
            let parts = value.split(';').filter_map(|part| {
                let (name, result) = part.split_once('=')?;
                let word = result
                    .trim_start()
                    .split(|c: char| !c.is_ascii_alphabetic());
                (name.trim() == method).then(|| word.into_iter().next().unwrap_or("").to_owned())
            });
            parts.collect()
        };
        let dmarc = results("dmarc");
        if dmarc
            .iter()
            .any(|result| ["pass", "fail"].contains(&result.as_str()))
        {
            return dmarc.iter().any(|result| result == "fail");
        }
        let (dkim, spf) = (results("dkim"), results("spf"));
        // One valid signature is enough.
        !dkim.is_empty()
            && dkim.iter().all(|result| result == "fail")
            && spf
                .iter()
                .any(|result| ["fail", "softfail"].contains(&result.as_str()))
    })
}

pub(crate) fn assign_vendor(state: &State, doc: &mut Document) {
    let Some(email) = &doc.email else {
        return;
    };
    let resolved = vendor_of(state, &doc.org_id, &email.from_address).map(|found| found.cloned());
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
                if let Some(email) = &mut doc.email {
                    email.check.get_or_insert_default().auto_accept = true;
                }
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
/// The line in the run log for a file that is already there.
pub(crate) fn skipped(name: &str, prior: &Document) -> String {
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

/// Turn every PDF and e-invoice attachment of a message into a document. Returns (found, new, saved).
/// `saved` is false if one could not be written, so that the email has to be read again.
pub(crate) fn save_message(
    app: &Arc<App>,
    integration: &Integration,
    raw: &[u8],
    run_id: &str,
) -> (usize, usize, bool) {
    let Some(msg) = MessageParser::default().parse(raw) else {
        return (0, 0, true);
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
    let forged = reported_forged(&msg);
    let message_id = msg.message_id().unwrap_or("").to_string();
    let date = msg
        .date()
        .and_then(|d| chrono::DateTime::parse_from_rfc3339(&d.to_rfc3339()).ok())
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
    let skip_before = app.store.org(&integration.org_id).skip_before;
    if !skip_before.is_empty() && date < skip_before {
        return (0, 0, true);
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
    if files.is_empty() {
        for (name, image) in crate::missed_mail::scans(&msg) {
            match crate::scan::image_to_pdf(image) {
                Ok(pdf) => files.push((name.to_string(), pdf)),
                Err(error) => app.item_log(
                    &integration.id,
                    format!(
                        "Could not read the image {name} from {from_address} ({subject}): {error}"
                    ),
                ),
            }
        }
    }
    let (documents, problems) = crate::einvoice::intake(files, true);
    for (name, error) in problems {
        app.item_log(
            &integration.id,
            format!("Could not read the e-invoice {name} from {from_address} ({subject}): {error}"),
        );
    }
    let (found, mut new, mut saved) = (documents.len(), 0, true);
    let reminder = crate::payment_reminder::recognize(&msg, &date);
    // The list leaves it out while Open Issues tell about it.
    let told = reminder.as_ref().is_some_and(|reminder| !reminder.unsure);
    if found == 0 {
        let missed = crate::missed_mail::of(&msg, integration, &date);
        if missed.is_some_and(|mail| {
            app.store
                .update(|state| crate::missed_mail::add(&mut state.missed_mails, mail))
        }) && !told
        {
            app.item_log(
                &integration.id,
                format!("An email from {from_address} points to an invoice, but has no file that BillCraft can read ({subject})"),
            );
        }
    }
    let mut saved_ids = Vec::new();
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
                forged,
                check: Some(Default::default()),
            }),
            metadata: file_metadata(&name),
            exports: Default::default(),
            run_id: Some(run_id.to_string()),
            tags: Default::default(),
            type_check: None,
            same_invoice: None,
            accepted_by_person: false,
            auto_accepted: false,
        };
        let line = match app.store.store_with_xml(doc, &pdf, xml.as_deref()) {
            Ok(doc) => {
                new += 1;
                saved_ids.push(doc.id.clone());
                let sender = if doc.vendor.is_empty() {
                    &from_address
                } else {
                    &doc.vendor
                };
                format!("New document from {sender} ({subject})")
            }
            Err(IntakeError::Duplicate { id, .. }) => {
                let line = app.store.read(|state| {
                    let prior = state.documents.iter().find(|doc| doc.id == id);
                    prior.map_or_else(String::new, |prior| skipped(&name, prior))
                });
                saved_ids.push(id);
                line
            }
            Err(IntakeError::Storage(error)) => {
                saved = false;
                format!("Could not save an attachment ({name}): {error}")
            }
        };
        if !line.is_empty() {
            app.item_log(&integration.id, line);
        }
    }
    if let Some(reminder) = reminder {
        let mail = crate::payment_reminder::MailReminder {
            id: new_id(),
            org_id: integration.org_id.clone(),
            integration_id: integration.id.clone(),
            message_id,
            from_name,
            from_address: from_address.clone(),
            subject: subject.clone(),
            date,
            documents: saved_ids,
            reminder,
            created_at: Utc::now(),
        };
        // An email that is read again after a failure brings its reminder then.
        let added = saved
            && app
                .store
                .update(|state| crate::payment_reminder::add(&mut state.mail_reminders, mail));
        if added {
            app.item_log(
                &integration.id,
                format!("An email from {from_address} looks like a payment reminder ({subject})"),
            );
        }
    }
    (found, new, saved)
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
        let (found, new, _) = save_message(app, integration, raw.as_bytes(), "run");
        (found, new)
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

    #[test]
    fn a_reported_failure_marks_the_sender_as_forged() {
        for (header, forged) in [
            ("", false),
            (
                "Authentication-Results: mx.test; dmarc=fail (p=NONE) header.from=a.test\r\n",
                true,
            ),
            (
                "Authentication-Results: mx.test;\r\n dkim=pass; spf=fail; dmarc=pass\r\n",
                false,
            ),
            // Forwarded emails fail SPF, and their signature can still be valid.
            (
                "Authentication-Results: mx.test; spf=fail; dkim=pass\r\n",
                false,
            ),
            (
                "Authentication-Results: mx.test; spf=softfail; dkim=none\r\n",
                false,
            ),
            (
                "authentication-results: mx.test; dkim=FAIL (bad); spf=softfail\r\n",
                true,
            ),
            (
                "Authentication-Results: spf=fail; dkim=fail; dmarc=none\r\n",
                true,
            ),
            ("X-Note: dmarc=fail\r\n", false),
        ] {
            let raw = format!("{header}From: a@a.test\r\nSubject: Hi\r\n\r\nText\r\n");
            let msg = mail_parser::MessageParser::default()
                .parse(raw.as_bytes())
                .unwrap();
            assert_eq!(reported_forged(&msg), forged, "{header}");
        }
    }
}
