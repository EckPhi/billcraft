use super::package::{http_url, Access, Body, Method};
use super::runtime::{Failure, Operation};
use super::{f, file_name, pattern_for, write_folder_pdf};
use crate::classification::ExportContext;
use crate::model::{Destination, Document, FailureCode, SmtpSettings};
use crate::template::{export_path, export_vars, render};
use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::header::{HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_RESPONSE: usize = 256 * 1024;
/// Time for all additional requests of a delivery, so that enough is left for the document.
const ADDITIONAL_TIME: Duration = Duration::from_secs(30);
/// The same for a connection test, which has 10 seconds.
const ADDITIONAL_TEST_TIME: Duration = Duration::from_secs(5);
#[cfg(test)]
thread_local! {
    /// Shortens the time for additional requests of deliveries started from this test's thread.
    pub static TEST_ADDITIONAL_TIME: std::cell::Cell<Option<Duration>> =
        const { std::cell::Cell::new(None) };
}

fn additional_time(operation: Operation) -> Duration {
    #[cfg(test)]
    if let Some(limit) = TEST_ADDITIONAL_TIME.get() {
        return limit;
    }
    match operation {
        Operation::Test => ADDITIONAL_TEST_TIME,
        _ => ADDITIONAL_TIME,
    }
}

/// Values in a multipart request or a query.
const MAX_VALUES: usize = 64;

#[derive(Debug)]
pub struct Denied(pub &'static str);
impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Denied {}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    FolderProbe,
    FolderWrite,
    MailProbe,
    MailSend {
        subject: String,
        body: String,
    },
    Http {
        endpoint: String,
        #[serde(default)]
        json: Value,
        multipart: Option<Multipart>,
        /// Only for lookups.
        #[serde(default)]
        query: BTreeMap<String, String>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Multipart {
    field: String,
    filename: String,
    #[serde(default)]
    fields: BTreeMap<String, Values>,
}

/// A form field, which a list repeats once for each value.
#[derive(Deserialize)]
#[serde(untagged)]
enum Values {
    One(String),
    Many(Vec<String>),
}

impl Values {
    fn as_slice(&self) -> &[String] {
        match self {
            Self::One(value) => std::slice::from_ref(value),
            Self::Many(values) => values,
        }
    }
}

pub struct Invocation {
    access: Access,
    temporary_endpoints: BTreeSet<String>,
    operation: Operation,
    destination: Destination,
    data_dir: PathBuf,
    smtp: SmtpSettings,
    docs: Vec<Document>,
    contexts: HashMap<String, ExportContext>,
    runtime: tokio::runtime::Handle,
    /// How often each endpoint or operation was used.
    used: BTreeMap<String, u8>,
    response_ids: BTreeMap<String, String>,
    /// The ID in the first successful reply: the record that later requests complete.
    created_id: Option<String>,
    /// A request succeeded, even if it was only a temporary upload.
    accepted: bool,
    /// A request that can create the record succeeded.
    delivered: bool,
    /// A delivery was sent, but its outcome is unknown.
    uncertain: bool,
    /// The uncertain delivery can have left a record. It was not only a temporary upload.
    record_uncertain: bool,
    redactions: Vec<String>,
    pub deadline: Instant,
    /// What is left for additional requests.
    additional_time: Duration,
}

impl Invocation {
    pub fn new(
        manifest: &super::package::Manifest,
        operation: Operation,
        destination: Destination,
        data_dir: PathBuf,
        smtp: SmtpSettings,
        docs: Vec<Document>,
        contexts: HashMap<String, ExportContext>,
    ) -> Self {
        let mut redactions = vec![];
        for key in destination.secret_fields.iter().cloned().chain(
            manifest
                .fields
                .iter()
                .filter(|f| f.kind.secret())
                .map(|f| f.key.clone()),
        ) {
            if let Some(value) = destination.fields.get(&key) {
                if let Some(headers) = value.as_object() {
                    for (name, value) in headers {
                        let value = crate::template::value_to_text(value);
                        if worth_redacting(name, value.trim()) {
                            if let Some((scheme, credential)) = value.split_once(' ') {
                                if matches!(
                                    scheme.to_ascii_lowercase().as_str(),
                                    "token" | "bearer" | "basic"
                                ) && !credential.trim().is_empty()
                                {
                                    redactions.push(credential.trim().to_owned());
                                }
                            }
                            redactions.push(value.trim().to_owned());
                        }
                    }
                } else if let Some(value) = value.as_str().map(str::trim).filter(|v| !v.is_empty())
                {
                    redactions.push(value.to_owned());
                }
            }
        }
        if let Access::Http { endpoints } = &manifest.host_capability {
            for endpoint in endpoints.values() {
                let configured = endpoint.url_field.as_ref().map(|key| f(&destination, key));
                if let Some(url) = endpoint
                    .url
                    .as_deref()
                    .or(configured.as_deref())
                    .and_then(|url| http_url(url).ok())
                {
                    if !url.username().is_empty() || url.password().is_some() {
                        let username = decode_userinfo(url.username());
                        let password = decode_userinfo(url.password().unwrap_or_default());
                        redactions.push(STANDARD.encode(format!("{username}:{password}")));
                        if !password.is_empty() {
                            redactions.push(password);
                        }
                    }
                    redactions.extend(
                        url.query_pairs()
                            .filter(|(name, value)| worth_redacting(name, value))
                            .map(|(_, value)| value.into_owned()),
                    );
                }
            }
        }
        if !smtp.password.is_empty() {
            redactions.push(smtp.password.clone());
        }
        redactions.sort_by_key(|s| std::cmp::Reverse(s.len()));
        Self {
            access: manifest.host_capability.clone(),
            temporary_endpoints: manifest.temporary_endpoints.clone(),
            operation,
            destination,
            data_dir,
            smtp,
            docs,
            contexts,
            runtime: tokio::runtime::Handle::current(),
            used: BTreeMap::new(),
            response_ids: BTreeMap::new(),
            created_id: None,
            accepted: false,
            delivered: false,
            uncertain: false,
            record_uncertain: false,
            redactions,
            deadline: Instant::now(),
            additional_time: additional_time(operation),
        }
    }

    pub fn redact(&self, text: &str) -> String {
        self.redactions
            .iter()
            .fold(text.to_owned(), |text, secret| {
                text.replace(secret, "[redacted]")
            })
    }

    pub fn document_ids(&self) -> BTreeSet<&str> {
        self.docs.iter().map(|doc| doc.id.as_str()).collect()
    }

    /// Size of the PDFs an email delivery attaches; 0 for other destinations.
    pub fn mail_bytes(&self) -> u64 {
        if !matches!(self.access, Access::Mail { .. }) {
            return 0;
        }
        let dir = self.data_dir.join("documents");
        self.docs
            .iter()
            .filter_map(|doc| std::fs::metadata(dir.join(&doc.pdf_file)).ok())
            .map(|file| file.len())
            .sum()
    }

    pub fn delivered(&self) -> bool {
        self.delivered
    }

    /// Was a delivery sent without learning whether it arrived?
    pub fn uncertain(&self) -> bool {
        self.uncertain
    }

    /// Can the uncertain delivery have left a record?
    pub fn record_uncertain(&self) -> bool {
        self.record_uncertain
    }

    /// Did the recipient get a delivery request, or might it have?
    pub fn may_have_delivered(&self) -> bool {
        self.accepted || self.delivered || self.uncertain
    }

    pub fn created_id(&self) -> Option<String> {
        self.created_id.as_deref().map(|id| self.redact(id))
    }

    /// Tell the exporter why a host call failed. It can return the code as its own.
    /// `counts` is false for additional requests that never leave a record, such as a new tag.
    fn failed(&mut self, error: anyhow::Error, temporary: bool, counts: bool) -> Value {
        let mut failure = Failure::from_error(error);
        let unanswered = failure.code == Some(FailureCode::PartialDelivery);
        self.uncertain |= unanswered && counts;
        self.record_uncertain |= unanswered && !temporary;
        // The reason for a later failure does not undo an earlier delivery. Requests that never
        // leave a record are none.
        if self.delivered || self.record_uncertain {
            failure.code = Some(FailureCode::PartialDelivery);
        } else if unanswered && !counts {
            failure.code = Some(FailureCode::TemporaryFailure);
        }
        let text = self.redact(&failure.message.chars().take(1000).collect::<String>());
        match failure.code {
            Some(code) => json!({"error": text, "code": code}),
            None => json!({"error": text}),
        }
    }

    pub fn call(&mut self, request: Request) -> Result<Value> {
        if self.operation == Operation::Validate || Instant::now() >= self.deadline {
            return Err(Denied("Exporter capability denied during this operation").into());
        }
        let testing = self.operation == Operation::Test;
        let result = match (self.access.clone(), request) {
            (Access::Folder { directory }, Request::FolderProbe) if testing => {
                self.claim("folder")?;
                let root = self.root(&directory);
                std::fs::create_dir_all(&root)
                    .and_then(|_| {
                        tempfile::Builder::new()
                            .prefix(".billcraft-test-")
                            .tempfile_in(&root)
                    })
                    .map(|_| format!("{} can be written to", root.display()))
                    .map_err(|error| {
                        folder_error(
                            anyhow::Error::from(error).context("The folder can't be written to"),
                        )
                    })
            }
            (Access::Folder { directory }, Request::FolderWrite)
                if self.operation == Operation::One =>
            {
                self.claim("folder")?;
                self.folder(&directory)
            }
            (Access::Mail { recipient }, Request::MailProbe) if testing => {
                self.claim("mail")?;
                self.check_mail(&recipient)
            }
            (Access::Mail { recipient }, Request::MailSend { subject, body }) if !testing => {
                self.claim("mail")?;
                ensure!(
                    subject.len() <= 8192 && body.len() <= 256 * 1024,
                    "Exporter email exceeds its limits"
                );
                self.check_mail(&recipient).and_then(|_| {
                    self.runtime.block_on(async {
                        tokio::time::timeout_at(
                            self.deadline.into(),
                            send_email(
                                &self.smtp,
                                &f(&self.destination, &recipient),
                                &self.data_dir.join("documents"),
                                &self.docs,
                                (&subject, &body),
                                &self.contexts,
                            ),
                        )
                        .await
                        .unwrap_or_else(|_| Err(unanswered("Sending the email timed out")))
                    })
                })
            }
            (
                Access::Http { endpoints },
                Request::Http {
                    endpoint,
                    json,
                    multipart,
                    query,
                },
            ) => {
                let Some(endpoint_spec) = endpoints.get(&endpoint) else {
                    return Err(Denied("Exporter endpoint is outside the configured grant").into());
                };
                let get = endpoint_spec.method == Method::Get;
                if (testing && !get)
                    || (!testing && get && !endpoint_spec.lookup)
                    || (!query.is_empty() && !endpoint_spec.lookup)
                    || (!testing
                        && match endpoint_spec.body {
                            Body::JsonPdfBatch | Body::Json | Body::None => self.docs.is_empty(),
                            _ => self.docs.len() != 1,
                        })
                {
                    return Err(Denied("Exporter endpoint is denied for this operation").into());
                }
                self.claim_up_to(&endpoint, endpoint_spec.max_calls.unwrap_or(1))?;
                return self.http(&endpoint, endpoint_spec, json, multipart, &query);
            }
            _ => return Err(Denied("Exporter attempted an undeclared capability").into()),
        };
        match result {
            Ok(reference) => {
                self.delivered |= !testing;
                Ok(
                    json!({"reference": self.redact(&reference.chars().take(1000).collect::<String>())}),
                )
            }
            Err(error) => Ok(self.failed(error, false, true)),
        }
    }

    fn claim(&mut self, operation: &str) -> Result<()> {
        self.claim_up_to(operation, 1)
    }

    fn claim_up_to(&mut self, operation: &str, limit: u8) -> Result<()> {
        let calls = self.used.entry(operation.to_owned()).or_default();
        *calls += 1;
        if *calls > limit {
            return Err(Denied("Exporter host call budget exceeded").into());
        }
        Ok(())
    }

    fn root(&self, key: &str) -> PathBuf {
        super::folder_root(&self.data_dir, &self.destination, key)
    }

    fn folder(&self, key: &str) -> Result<String> {
        let doc = &self.docs[0];
        let context = &self.contexts[&doc.id];
        let rel = export_path(
            doc,
            &pattern_for(&self.destination, &context.org),
            &context.classification,
        )?;
        // The exporter never chooses this path, and nothing in BillCraft creates links. A linked
        // subfolder is the server owner's own setup, for example a year kept on another disk.
        let path = rel
            .split('/')
            .fold(self.root(key), |path, part| path.join(part));
        let pdf = read_pdf(&self.data_dir.join("documents"), doc)?;
        write_folder_pdf(&path, &doc.id, &pdf).map_err(folder_error)
    }

    fn check_mail(&self, recipient: &str) -> Result<String> {
        let missing = |text| Err(Failure::new(FailureCode::InvalidConfiguration, text).into());
        if f(&self.destination, recipient)
            .parse::<lettre::message::Mailbox>()
            .is_err()
        {
            return missing("Enter the address documents are sent to");
        }
        if self.smtp.host.is_empty() {
            return missing("Set up the outgoing mail server (SMTP) in Settings first");
        }
        #[cfg(feature = "package-test")]
        crate::test_endpoints::ensure_loopback(&self.smtp.host)
            .map_err(Failure::with_code(FailureCode::InvalidConfiguration))?;
        Ok("Ready".into())
    }

    fn http(
        &mut self,
        name: &str,
        endpoint: &super::package::Endpoint,
        json: Value,
        multipart: Option<Multipart>,
        query: &BTreeMap<String, String>,
    ) -> Result<Value> {
        let temporary = self.temporary_endpoints.contains(name);
        let additional = endpoint.additional();
        let counts = !(temporary && additional);
        let started = Instant::now();
        let mut deadline = self.deadline;
        if additional {
            if self.additional_time.is_zero() {
                let text = "Additional requests took too long";
                let error = Failure::new(FailureCode::ServiceUnavailable, text).into();
                return Ok(self.failed(error, temporary, counts));
            }
            deadline = deadline.min(started + self.additional_time);
        }
        let result = self.runtime.block_on(async {
            tokio::time::timeout_at(
                deadline.into(),
                self.request(endpoint, json, multipart, query),
            )
            .await
            .unwrap_or_else(|_| {
                let text = "The request timed out";
                Err(if endpoint.method == Method::Post {
                    unanswered(text)
                } else {
                    Failure::new(FailureCode::ServiceUnavailable, text).into()
                })
            })
        });
        if additional {
            self.additional_time = self.additional_time.saturating_sub(started.elapsed());
        }
        let (status, text) = match result {
            Ok(response) => response,
            Err(error) => return Ok(self.failed(error, temporary, counts)),
        };
        // A service can fail after it saved the document, and a gateway can lose its answer.
        let uncertain = matches!(status, 500 | 502 | 504 | 524) && endpoint.method == Method::Post;
        self.uncertain |= uncertain && counts;
        self.record_uncertain |= uncertain && !temporary;
        if (200..300).contains(&status) && endpoint.method == Method::Post {
            self.accepted |= counts;
            self.delivered |= !temporary;
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                if let Some(id) = value["id"].as_str().filter(|id| valid_segment(id)) {
                    self.response_ids.insert(name.to_owned(), id.to_owned());
                    if !temporary {
                        self.created_id.get_or_insert_with(|| id.to_owned());
                    }
                }
            }
        }
        Ok(json!({"status": status, "text": self.redact(&text)}))
    }

    async fn request(
        &self,
        endpoint: &super::package::Endpoint,
        mut json: Value,
        multipart: Option<Multipart>,
        query: &BTreeMap<String, String>,
    ) -> Result<(u16, String)> {
        let mut url = if let Some(url) = &endpoint.url {
            http_url(url)?
        } else {
            http_url(&f(
                &self.destination,
                endpoint.url_field.as_deref().unwrap(),
            ))?
        };
        if let Some(previous) = &endpoint.response_id_from {
            let id = self
                .response_ids
                .get(previous)
                .context("The preceding exporter request did not return an ID")?;
            url.path_segments_mut()
                .map_err(|_| anyhow::anyhow!("Invalid exporter upload address"))?
                .pop_if_empty()
                .push(id);
        }
        if !endpoint.suffix.is_empty() {
            url.set_path(&format!(
                "{}{}",
                url.path().trim_end_matches('/'),
                endpoint.suffix
            ));
        }
        if !query.is_empty() {
            ensure!(
                query.len() <= MAX_VALUES
                    && query.iter().all(|(k, v)| k.len() <= 128 && v.len() <= 4096),
                "Invalid exporter query"
            );
            url.query_pairs_mut().extend_pairs(query);
        }
        let userinfo = if !url.username().is_empty() || url.password().is_some() {
            let username = decode_userinfo(url.username());
            let password = url.password().map(decode_userinfo);
            let _ = url.set_password(None);
            let _ = url.set_username("");
            Some((username, password))
        } else {
            None
        };
        #[cfg(feature = "package-test")]
        let url = crate::test_endpoints::redirect(url)
            .map_err(Failure::with_code(FailureCode::InvalidConfiguration))?;
        let client = reqwest::Client::builder();
        #[cfg(feature = "package-test")]
        let client = client.no_proxy();
        let client = client
            .referer(false)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            // Shorter than the whole request, so an unreachable server is not mistaken for one
            // that received the document and did not answer.
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(30))
            .build()?;
        let mut request = if endpoint.method == Method::Get {
            client.get(url)
        } else {
            client.post(url)
        };
        if endpoint.body != Body::Multipart {
            ensure!(
                multipart.is_none(),
                "This endpoint does not accept multipart data"
            );
        }
        request = match endpoint.body {
            Body::None => request,
            Body::Json => request.json(&json),
            Body::JsonPdf => {
                json.as_object_mut()
                    .context("PDF export requires a JSON object")?
                    .insert(
                        "pdfBase64".into(),
                        Value::String(
                            STANDARD
                                .encode(read_pdf(&self.data_dir.join("documents"), &self.docs[0])?),
                        ),
                    );
                request.json(&json)
            }
            Body::JsonPdfBatch => {
                let items = json
                    .get_mut("documents")
                    .and_then(Value::as_array_mut)
                    .context("Batch PDF export requires a documents array")?;
                ensure!(
                    items.len() == self.docs.len(),
                    "Batch PDF export requires one object per document"
                );
                for (item, doc) in items.iter_mut().zip(&self.docs) {
                    item.as_object_mut()
                        .context("Batch PDF export requires document objects")?
                        .insert(
                            "pdfBase64".into(),
                            Value::String(
                                STANDARD.encode(read_pdf(&self.data_dir.join("documents"), doc)?),
                            ),
                        );
                }
                request.json(&json)
            }
            Body::Multipart => {
                let data = multipart.context("Exporter did not provide multipart fields")?;
                ensure!(
                    data.fields
                        .values()
                        .map(|values| values.as_slice().len())
                        .sum::<usize>()
                        <= MAX_VALUES
                        && !data.field.is_empty()
                        && data.field.len() <= 128
                        && !data.filename.is_empty()
                        && data.filename.len() <= 1024
                        && !data.filename.contains(['/', '\\', '\r', '\n']),
                    "Invalid exporter attachment fields"
                );
                let pdf = read_pdf(&self.data_dir.join("documents"), &self.docs[0])?;
                let part = reqwest::multipart::Part::bytes(pdf)
                    .file_name(data.filename)
                    .mime_str("application/pdf")?;
                let mut form = reqwest::multipart::Form::new().part(data.field, part);
                for (key, values) in &data.fields {
                    for value in values.as_slice() {
                        form = form.text(key.clone(), value.clone());
                    }
                }
                request.multipart(form)
            }
        };
        for (name, value) in &endpoint.headers {
            let (name, value) = header(name, value)?;
            request = request.header(name, value);
        }
        if let Some(headers) = endpoint
            .headers_field
            .as_ref()
            .and_then(|key| self.destination.fields.get(key))
            .and_then(Value::as_object)
        {
            for (name, value) in headers {
                let (name, value) =
                    configured_header(name, &crate::template::value_to_text(value))?;
                request = request.header(name, value);
            }
        }
        if endpoint.credential_field.is_none() {
            if let Some((username, password)) = userinfo {
                request = request.basic_auth(username, password);
            }
        }
        if let Some(key) = &endpoint.credential_field {
            let mut value = HeaderValue::from_str(&format!(
                "{}{}",
                endpoint.credential_prefix,
                f(&self.destination, key)
            ))?;
            value.set_sensitive(true);
            request = request.header(reqwest::header::AUTHORIZATION, value);
        }
        let mut response = request.send().await.map_err(|error| {
            let error = error.without_url();
            let code = if error.is_builder() {
                FailureCode::InvalidConfiguration
            } else if error.is_connect() || endpoint.method == Method::Get {
                FailureCode::ServiceUnavailable
            } else {
                FailureCode::PartialDelivery
            };
            Failure::with_code(code)(error.into())
        })?;
        let status = response.status().as_u16();
        let mut bytes = Vec::new();
        // The status already says whether the document arrived. Failing on a broken body would
        // mark a delivered document as failed, and a retry would send it twice.
        while let Ok(Some(chunk)) = response.chunk().await {
            let remaining = MAX_RESPONSE - bytes.len();
            bytes.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
            if bytes.len() == MAX_RESPONSE {
                break;
            }
        }
        Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
    }
}

/// A delivery that was sent without learning whether it arrived.
fn unanswered(text: &str) -> anyhow::Error {
    Failure::new(FailureCode::PartialDelivery, text).into()
}

/// Codes for folder errors that the user or a retry can fix.
fn folder_error(error: anyhow::Error) -> anyhow::Error {
    use std::io::ErrorKind::*;
    let kind = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<std::io::Error>())
        .map(std::io::Error::kind);
    let code = match kind {
        Some(
            PermissionDenied | NotFound | NotADirectory | IsADirectory | ReadOnlyFilesystem
            | AlreadyExists | InvalidInput | InvalidFilename,
        ) => FailureCode::InvalidConfiguration,
        _ => FailureCode::TemporaryFailure,
    };
    Failure::with_code(code)(error)
}

fn mail_error(error: lettre::transport::smtp::Error) -> anyhow::Error {
    let code = match error.status().map(|status| status.to_string()) {
        Some(status) if matches!(status.as_str(), "530" | "534" | "535" | "538") => {
            FailureCode::AuthenticationFailed
        }
        Some(_) if error.is_transient() => FailureCode::TemporaryFailure,
        Some(_) => FailureCode::PermanentFailure,
        None if error.is_client() => FailureCode::InvalidConfiguration,
        // lettre has no accessor for this kind. Other errors can follow a complete message.
        None if error.is_tls() || error.to_string().starts_with("Connection error") => {
            FailureCode::ServiceUnavailable
        }
        None => FailureCode::PartialDelivery,
    };
    Failure::new(code, format!("Sending failed: {error}")).into()
}

/// Is this header or query value long enough to be a secret? Replacing short values such as the
/// `1` in `?v=1` would corrupt unrelated text in the response.
fn worth_redacting(name: &str, value: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let sensitive = ["auth", "token", "key", "secret", "pass", "cookie", "sig"]
        .iter()
        .any(|part| name.contains(part));
    value.len() >= if sensitive { 4 } else { 8 }
}

fn decode_userinfo(value: &str) -> String {
    percent_encoding::percent_decode_str(value)
        .decode_utf8_lossy()
        .into_owned()
}

fn valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= 128
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A header the package declares.
pub fn header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue)> {
    let (name, value) = configured_header(name, value)?;
    if matches!(
        name.as_str(),
        "host" | "proxy-authorization" | "connection" | "te" | "trailer" | "expect"
    ) {
        bail!("The exporter cannot override {name}");
    }
    Ok((name, value))
}

/// A header the user configured. They may set `Host`, for example to reach a virtual host by IP
/// address, but not the headers that describe the message BillCraft writes.
pub fn configured_header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue)> {
    let name = HeaderName::from_bytes(name.as_bytes()).context("Invalid exporter header name")?;
    if matches!(
        name.as_str(),
        "transfer-encoding" | "content-length" | "upgrade"
    ) {
        bail!("BillCraft sets the {name} header itself. Remove it from the destination");
    }
    let mut value = HeaderValue::from_str(value).context("Invalid exporter header value")?;
    value.set_sensitive(true);
    Ok((name, value))
}

fn read_pdf(dir: &Path, doc: &Document) -> Result<Vec<u8>> {
    crate::store::validate_pdf_name(&doc.pdf_file)?;
    std::fs::read(dir.join(&doc.pdf_file)).context("The PDF file is missing")
}

/// Email one or several documents (several: one message with a ZIP when the destination says so).
async fn send_email(
    smtp: &SmtpSettings,
    recipient: &str,
    pdf_dir: &std::path::Path,
    docs: &[Document],
    content: (&str, &str),
    contexts: &HashMap<String, ExportContext>,
) -> Result<String> {
    use lettre::message::{header::ContentType, Attachment, MultiPart, SinglePart};
    use lettre::Message;
    let to = recipient;
    let mut vars = export_vars(&docs[0]);
    vars["documentCount"] = json!(docs.len());
    let subject = render(content.0, &vars);
    let from = if smtp.from.is_empty() {
        smtp.username.clone()
    } else {
        smtp.from.clone()
    };
    let mut multipart = MultiPart::mixed().singlepart(SinglePart::plain(content.1.to_owned()));
    if docs.len() > 1 {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            let mut used = Default::default();
            for d in docs {
                let pdf = read_pdf(pdf_dir, d)?;
                let name = file_name(d, &contexts[&d.id]);
                zip.start_file(super::unique_name(&mut used, name, &d.id), opts)?;
                zip.write_all(&pdf)?;
            }
            zip.finish()?;
        }
        multipart = multipart.singlepart(
            Attachment::new("invoices.zip".into())
                .body(buf.into_inner(), ContentType::parse("application/zip")?),
        );
    } else {
        let pdf = read_pdf(pdf_dir, &docs[0])?;
        multipart = multipart.singlepart(
            Attachment::new(file_name(&docs[0], &contexts[&docs[0].id]))
                .body(pdf, ContentType::parse("application/pdf")?),
        );
    }
    let email = Message::builder()
        .from(
            from.parse()
                .map_err(|e| anyhow!("Bad sender address: {e}"))
                .map_err(Failure::with_code(FailureCode::InvalidConfiguration))?,
        )
        .to(to
            .parse()
            .map_err(|e| anyhow!("Bad recipient address: {e}"))
            .map_err(Failure::with_code(FailureCode::InvalidConfiguration))?)
        .subject(subject)
        .multipart(multipart)?;
    deliver_mail(smtp, email).await
}

/// Refuses what is no name or IP address, such as a name with a port.
pub(crate) fn check_mail_host(host: &str) -> Result<()> {
    let name = host.strip_suffix('.').unwrap_or(host);
    let is_name = name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        });
    ensure!(
        is_name || host.parse::<std::net::IpAddr>().is_ok(),
        Failure::new(
            FailureCode::InvalidConfiguration,
            "Enter only the name of the mail server, such as smtp.example.com. The port has its own field"
        )
    );
    Ok(())
}

/// Who sends plain messages, if the mail server is set up.
pub(crate) fn mail_sender(smtp: &SmtpSettings) -> Result<lettre::message::Mailbox> {
    let invalid = |text: String| Failure::new(FailureCode::InvalidConfiguration, text);
    ensure!(
        !smtp.host.trim().is_empty(),
        invalid("Set up the outgoing mail server (SMTP) first".into())
    );
    check_mail_host(&smtp.host)?;
    let from = if smtp.from.is_empty() {
        &smtp.username
    } else {
        &smtp.from
    };
    let from = from.parse();
    Ok(from.map_err(|error| invalid(format!("Bad sender address: {error}")))?)
}

/// Sends a plain message that is no export.
pub(crate) async fn send_text(
    smtp: &SmtpSettings,
    recipient: &str,
    subject: &str,
    text: &str,
) -> Result<()> {
    let invalid = |text: String| Failure::new(FailureCode::InvalidConfiguration, text);
    let from = mail_sender(smtp)?;
    #[cfg(feature = "package-test")]
    crate::test_endpoints::ensure_loopback(&smtp.host)
        .map_err(Failure::with_code(FailureCode::InvalidConfiguration))?;
    let email = lettre::Message::builder()
        .from(from)
        .to(recipient
            .parse()
            .map_err(|error| invalid(format!("Bad recipient address: {error}")))?)
        .subject(subject)
        .header(lettre::message::header::ContentType::TEXT_PLAIN)
        .body(text.to_owned())?;
    deliver_mail(smtp, email).await.map(drop)
}

/// Sends JSON with an ID that lets the recipient notice a repetition.
pub(crate) async fn post_json(url: reqwest::Url, id: &str, body: &Value) -> Result<()> {
    #[cfg(feature = "package-test")]
    let url = crate::test_endpoints::redirect(url)
        .map_err(Failure::with_code(FailureCode::InvalidConfiguration))?;
    let response = reqwest::Client::builder()
        .referer(false)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
        .build()?
        .post(url)
        .header("Idempotency-Key", id)
        .json(body)
        .send()
        .await
        .map_err(|error| {
            // The address can contain a secret.
            let error = error.without_url();
            let code = if error.is_builder() {
                FailureCode::InvalidConfiguration
            } else if error.is_connect() {
                FailureCode::ServiceUnavailable
            } else {
                FailureCode::PartialDelivery
            };
            Failure::with_code(code)(error.into())
        })?;
    let status = response.status();
    let code = match status.as_u16() {
        200..=299 => return Ok(()),
        401 | 403 => FailureCode::AuthenticationFailed,
        429 => FailureCode::RateLimited,
        // The recipient can fail after it did its work, and a gateway after it passed the message on.
        500 | 502 | 504 | 524 => FailureCode::PartialDelivery,
        500..=599 => FailureCode::ServiceUnavailable,
        _ => FailureCode::PermanentFailure,
    };
    Err(Failure::new(
        code,
        format!("The webhook answered with status {}", status.as_u16()),
    )
    .into())
}

/// Connects and signs in without sending anything.
pub(crate) async fn test_mail_server(smtp: &SmtpSettings) -> Result<()> {
    mail_sender(smtp)?;
    #[cfg(feature = "package-test")]
    crate::test_endpoints::ensure_loopback(&smtp.host)?;
    let transport = mail_transport(smtp)?;
    let connected = tokio::time::timeout(Duration::from_secs(30), transport.test_connection());
    match connected.await {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => bail!("The mail server did not accept the connection"),
        Ok(Err(error)) => bail!("The mail server refused the test: {error}"),
        Err(_) => bail!("The mail server did not answer in time"),
    }
}

async fn deliver_mail(smtp: &SmtpSettings, email: lettre::Message) -> Result<String> {
    use lettre::AsyncTransport;
    let resp = mail_transport(smtp)?
        .send(email)
        .await
        .map_err(mail_error)?;
    Ok(resp.message().collect::<Vec<_>>().join(" "))
}

fn mail_transport(
    smtp: &SmtpSettings,
) -> Result<lettre::AsyncSmtpTransport<lettre::Tokio1Executor>> {
    use lettre::{AsyncSmtpTransport, Tokio1Executor};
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
    Ok(builder.build())
}

#[cfg(test)]
mod tests {
    use super::worth_redacting;

    #[test]
    fn redaction_skips_values_too_short_to_be_secrets() {
        assert!(!worth_redacting("v", "1"));
        assert!(!worth_redacting("token", "1"));
        assert!(!worth_redacting("format", "json"));
        assert!(worth_redacting("X-Api-Key", "s3cr"));
        assert!(worth_redacting("code", "long-enough"));
    }
}
