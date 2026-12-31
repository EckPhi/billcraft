use super::contract::{Operation, ProviderError};
use reqwest::{header, Client, Method, StatusCode, Url};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(super) const MAX_BODY: usize = 512 * 1024;
/// The largest file that the Inbox accepts from an upload.
pub(super) const MAX_UPLOAD: usize = 20 << 20;
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 8 });
/// Uploading an original takes longer than exchanging JSON.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(100);
/// The ERP holds a request for changes for up to 25 seconds before it answers.
const WAITING_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 40 });
const MAX_RETRY_WAIT: Duration = Duration::from_secs(2);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub endpoint: String,
    #[serde(default)]
    pub query: BTreeMap<String, String>,
    /// Keep JSON text intact through the host, including decimal tokens in provider protocols.
    pub body: Option<String>,
}

#[derive(Serialize)]
#[serde(tag = "status", content = "data", rename_all = "snake_case")]
pub enum CallResult {
    Ok(String),
    Error(ProviderError),
}

/// The invoice PDF of an `attach_original` request, already checked against its digest.
#[derive(Clone)]
pub struct Original {
    pub bytes: axum::body::Bytes,
    pub sha256: [u8; 32],
}

/// The file of a `read_upload` request. The adapter only sees its digest.
pub(super) type Received = Arc<Mutex<Option<Vec<u8>>>>;

/// Ends requests as soon as the sender is dropped.
pub(super) type Lifeline = tokio::sync::watch::Receiver<()>;

async fn cut(lifeline: Option<Lifeline>) {
    match lifeline {
        // Nothing is ever sent, so this returns when the sender is gone.
        Some(mut lifeline) => while lifeline.changed().await.is_ok() {},
        None => std::future::pending().await,
    }
}

pub trait Exchange: Send + Sync {
    fn call(
        &self,
        operation: Operation,
        idempotency_key: Option<&str>,
        original: Option<&Original>,
        call: Call,
        deadline: Instant,
    ) -> CallResult;
}

/// An administrator grants one operation access to one exact URL. POST read endpoints
/// must have read-only semantics, and write endpoints must enforce draft-only idempotent upsert.
pub struct Endpoint {
    pub name: String,
    pub operation: Operation,
    pub url: Url,
    pub method: Method,
    pub query_fields: HashSet<String>,
}

/// How the ERP expects the credential in the `Authorization` header.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    #[default]
    Bearer,
    /// Frappe API keys, written as `key:secret`.
    Token,
}

impl Scheme {
    /// The scheme that a package manifest declares.
    pub fn declared(definition: &serde_json::Value) -> anyhow::Result<Self> {
        definition
            .get("authorization")
            .map_or(Ok(Self::default()), Self::deserialize)
            .map_err(|_| anyhow::anyhow!("Unsupported financial integration authorization"))
    }

    pub fn header(self, secret: &str) -> anyhow::Result<header::HeaderValue> {
        let name = match self {
            Self::Bearer => "Bearer",
            Self::Token => "token",
        };
        anyhow::ensure!(
            !secret.trim().is_empty() && secret.len() <= 4096,
            "Invalid financial integration credential"
        );
        let mut value = header::HeaderValue::from_str(&format!("{name} {secret}"))
            .map_err(|_| anyhow::anyhow!("Invalid financial integration credential"))?;
        value.set_sensitive(true);
        Ok(value)
    }
}

/// Returns the credential if the connection may still call the ERP. The host asks before every
/// attempt, so disabling a connection also stops retries.
pub type Authorize = Box<dyn Fn() -> Option<header::HeaderValue> + Send + Sync>;

#[derive(Serialize)]
pub(super) struct WriteRequest<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub query: &'a BTreeMap<String, String>,
    pub key: Option<&'a str>,
    pub body: Option<&'a str>,
    pub original_sha256: Option<String>,
}

pub(super) type WriteCheckpoint =
    Box<dyn Fn(&WriteRequest<'_>) -> Result<header::HeaderValue, Failure> + Send + Sync>;

/// Why an attempt failed, as the host saw it. An adapter only learns a [`ProviderError`], and
/// can report something else.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    /// The connection was disabled or changed, so nothing was sent.
    Revoked,
    /// The reviewed inputs or the adapter's write changed before dispatch.
    WriteChanged,
    /// Nobody allows this unattended write now, for the given reason.
    Withheld(&'static str),
    /// BillCraft could not persist the write checkpoint.
    CheckpointUnavailable,
    /// No connection, including a failed TLS handshake, or one that broke.
    Unreachable,
    TimedOut,
    Status(u16),
    UnreadableBody,
}

/// What happened to the requests of a connection.
#[derive(Clone, Copy, Debug, Default)]
pub struct Observed {
    pub succeeded: bool,
    /// The latest failure, unless a request succeeded after it.
    pub last_failure: Option<Failure>,
    pub retry_after: Option<Duration>,
    pub may_have_written: bool,
    /// The ERP named the company as the reason for a 403.
    pub company_refused: bool,
}

pub type Observations = Arc<Mutex<Observed>>;

/// An endpoint that a package declares. The administrator supplies the origin.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct EndpointGrant {
    pub name: String,
    pub operation: Operation,
    pub method: GrantMethod,
    pub path: String,
    #[serde(default)]
    pub query_fields: HashSet<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum GrantMethod {
    Get,
    Post,
}

impl From<GrantMethod> for Method {
    fn from(method: GrantMethod) -> Self {
        match method {
            GrantMethod::Get => Self::GET,
            GrantMethod::Post => Self::POST,
        }
    }
}

/// The endpoints as a package manifest declares them.
pub fn declared(definition: &serde_json::Value) -> anyhow::Result<Vec<EndpointGrant>> {
    Vec::<EndpointGrant>::deserialize(&definition["endpoints"])
        .map_err(|error| anyhow::anyhow!("Invalid financial integration endpoints: {error}"))
}

/// Whether an adapter has an endpoint for an operation.
pub(super) fn offers(definition: &serde_json::Value, operation: Operation) -> bool {
    declared(definition)
        .is_ok_and(|endpoints| endpoints.iter().any(|found| found.operation == operation))
}

/// The endpoints in a package manifest, bound to an origin.
pub fn granted(definition: &serde_json::Value, origin: &Url) -> anyhow::Result<Vec<Endpoint>> {
    let grants = declared(definition)?;
    anyhow::ensure!(
        grants.len() <= 64,
        "Too many financial integration endpoints"
    );
    grants
        .into_iter()
        .map(|grant| {
            let url = origin.join(&grant.path)?;
            // Joining normalizes dot segments, backslashes and foreign hosts, so a path that
            // is not already in its final form changes here.
            anyhow::ensure!(
                url.origin() == origin.origin()
                    && url.path() == grant.path
                    && url.query().is_none(),
                "Financial integration endpoint {} needs a plain absolute path",
                grant.name
            );
            Ok(Endpoint {
                name: grant.name,
                operation: grant.operation,
                url,
                method: grant.method.into(),
                query_fields: grant.query_fields,
            })
        })
        .collect()
}

/// Checks a manifest's endpoints without a connection.
pub fn validate_grants(definition: &serde_json::Value) -> anyhow::Result<()> {
    let origin = Url::parse("https://erp.invalid")?;
    Scheme::declared(definition)?;
    check_endpoints(&origin, &granted(definition, &origin)?)
}

fn check_endpoints(origin: &Url, endpoints: &[Endpoint]) -> anyhow::Result<()> {
    let mut names = HashSet::new();
    for endpoint in endpoints {
        anyhow::ensure!(
            clean_https(&endpoint.url)
                && endpoint.url.origin() == origin.origin()
                && super::valid_id(&endpoint.name)
                && names.insert(&endpoint.name)
                && matches!(endpoint.method, Method::GET | Method::POST)
                && endpoint
                    .url
                    .query_pairs()
                    .all(|(name, _)| !endpoint.query_fields.contains(name.as_ref()))
                && (!endpoint.operation.is_write() || endpoint.method == Method::POST)
                && (!matches!(
                    endpoint.operation,
                    Operation::LookupInvoiceWrite | Operation::ReadUpload
                ) || endpoint.method == Method::GET)
                // These change what the ERP remembers, so a cache must not answer them.
                && (!matches!(
                    endpoint.operation,
                    Operation::ReadChanges
                        | Operation::AnswerRequests
                        | Operation::SendOverview
                        | Operation::UpdateVendor
                ) || endpoint.method == Method::POST),
            "Invalid financial integration endpoint grant"
        );
    }
    Ok(())
}

/// An ERP address: an HTTPS origin without a path or credentials.
pub fn is_origin(url: &Url) -> bool {
    clean_https(url) && url.path() == "/" && url.query().is_none()
}

pub struct Https {
    client: Client,
    endpoints: Vec<Endpoint>,
    authorize: Authorize,
    observations: Observations,
    checkpoint: Option<WriteCheckpoint>,
    lifeline: Option<Lifeline>,
    received: Received,
}

impl Https {
    pub fn new(
        origin: &Url,
        endpoints: Vec<Endpoint>,
        authorize: Authorize,
        observations: Observations,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            is_origin(origin),
            "Invalid financial integration HTTPS origin"
        );
        check_endpoints(origin, &endpoints)?;
        let client = Client::builder()
            // Tests replace the checked HTTPS address with a local HTTP service.
            .https_only(!cfg!(any(test, feature = "package-test")))
            .no_proxy()
            .referer(false)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(3))
            .build()
            .map_err(|_| anyhow::anyhow!("Could not initialize financial integration HTTPS"))?;
        Ok(Self {
            client,
            endpoints,
            authorize,
            observations,
            checkpoint: None,
            lifeline: None,
            received: Received::default(),
        })
    }

    /// For the live connection, which must end at once and receives files.
    pub(super) fn with_lifeline(mut self, lifeline: Lifeline, received: Received) -> Self {
        self.lifeline = Some(lifeline);
        self.received = received;
        self
    }

    pub(super) fn with_checkpoint(mut self, checkpoint: Option<WriteCheckpoint>) -> Self {
        self.checkpoint = checkpoint;
        self
    }

    fn failed(&self, failure: Failure) {
        self.observe(|seen| seen.last_failure = Some(failure));
    }

    fn observe(&self, change: impl FnOnce(&mut Observed)) {
        change(&mut self.observations.lock().unwrap_or_else(|e| e.into_inner()));
    }

    fn prepare(
        &self,
        endpoint: &Endpoint,
        url: Url,
        authorization: header::HeaderValue,
        key: Option<&str>,
        original: Option<&Original>,
        call: &Call,
    ) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .request(endpoint.method.clone(), url)
            .header(header::AUTHORIZATION, authorization)
            .query(&call.query);
        if let Some(key) = key {
            request = request.header("Idempotency-Key", key);
        }
        if let Some(body) = &call.body {
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .body(body.clone());
        }
        if let Some(original) = original {
            use base64::Engine;
            let digest = base64::engine::general_purpose::STANDARD.encode(original.sha256);
            request = request
                .header(header::CONTENT_TYPE, "application/pdf")
                .header("Content-Digest", format!("sha-256=:{digest}:"))
                .body(original.bytes.clone());
        }
        request
    }

    async fn request(
        &self,
        endpoint: &Endpoint,
        key: Option<&str>,
        original: Option<&Original>,
        call: &Call,
        deadline: Instant,
    ) -> CallResult {
        let write = endpoint.operation.is_write();
        let attempt_timeout = match endpoint.operation {
            Operation::ReadUpload => UPLOAD_TIMEOUT,
            Operation::ReadChanges => WAITING_TIMEOUT,
            _ if original.is_some() => UPLOAD_TIMEOUT,
            _ => ATTEMPT_TIMEOUT,
        };
        // The live connection decides itself when to ask again.
        let attempts = if write || endpoint.operation == Operation::ReadChanges {
            1
        } else {
            3
        };
        for attempt in 0..attempts {
            let time = deadline.saturating_duration_since(Instant::now());
            if time.is_zero() {
                break;
            }
            let Ok(url) = address(endpoint.url.clone()) else {
                self.failed(Failure::Unreachable);
                return CallResult::Error(ProviderError::Unavailable);
            };
            let authorization = if let Some(checkpoint) = self.checkpoint.as_ref().filter(|_| write)
            {
                checkpoint(&WriteRequest {
                    method: endpoint.method.as_str(),
                    url: endpoint.url.as_str(),
                    query: &call.query,
                    key,
                    body: call.body.as_deref(),
                    original_sha256: original.map(|original| crate::store::hex(&original.sha256)),
                })
            } else {
                (self.authorize)().ok_or(Failure::Revoked)
            };
            let authorization = match authorization {
                Ok(authorization) => authorization,
                Err(failure) => {
                    self.failed(failure);
                    return CallResult::Error(ProviderError::Unavailable);
                }
            };
            let request = self
                .prepare(endpoint, url, authorization, key, original, call)
                .timeout(time.min(attempt_timeout));
            let (error, delay) = match request.send().await {
                Ok(response) if response.status().is_success() => {
                    self.observe(|seen| seen.may_have_written = write);
                    match self.receive(endpoint.operation, response).await {
                        Ok(body) => {
                            self.observe(|seen| {
                                *seen = Observed {
                                    succeeded: true,
                                    may_have_written: write,
                                    ..Observed::default()
                                }
                            });
                            return CallResult::Ok(body);
                        }
                        Err(failure) => {
                            self.failed(failure);
                            if write {
                                return CallResult::Error(ProviderError::UncertainWrite);
                            }
                            // Asking again would return the same content.
                            if failure == Failure::UnreadableBody {
                                return CallResult::Error(ProviderError::Unavailable);
                            }
                            (ProviderError::Unavailable, backoff(attempt))
                        }
                    }
                }
                Ok(response) => {
                    let status = response.status();
                    let delay = retry_after(response.headers());
                    let company_refused = endpoint.operation == Operation::Health
                        && status == StatusCode::FORBIDDEN
                        && names_company(response).await;
                    self.observe(|seen| {
                        seen.last_failure = Some(Failure::Status(status.as_u16()));
                        seen.retry_after = delay;
                        seen.company_refused = company_refused;
                        seen.may_have_written =
                            write && http_failure(status, write) == ProviderError::UncertainWrite;
                    });
                    (
                        http_failure(status, write),
                        delay.unwrap_or_else(|| backoff(attempt)),
                    )
                }
                Err(error) => {
                    self.failed(transfer_failure(&error));
                    if write && !error.is_connect() {
                        self.observe(|seen| seen.may_have_written = true);
                        return CallResult::Error(ProviderError::UncertainWrite);
                    }
                    (ProviderError::Unavailable, backoff(attempt))
                }
            };
            if !matches!(
                error,
                ProviderError::Unavailable | ProviderError::RateLimited
            ) || attempt + 1 == attempts
                || delay > MAX_RETRY_WAIT
                || delay >= deadline.saturating_duration_since(Instant::now())
            {
                return CallResult::Error(error);
            }
            tokio::time::sleep(delay).await;
        }
        CallResult::Error(ProviderError::Unavailable)
    }

    /// The text for the adapter. A file stays here, and only its digest and size go on.
    async fn receive(
        &self,
        operation: Operation,
        response: reqwest::Response,
    ) -> Result<String, Failure> {
        if operation != Operation::ReadUpload {
            return String::from_utf8(read_body(response, MAX_BODY).await?)
                .map_err(|_| Failure::UnreadableBody);
        }
        use sha2::{Digest, Sha256};
        let file = read_body(response, MAX_UPLOAD).await?;
        let sha256 = crate::store::hex(&Sha256::digest(&file));
        let about = serde_json::json!({"sha256": sha256, "size": file.len()});
        *self.received.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
        Ok(about.to_string())
    }
}

/// Whether the ERP refused the company. Only this fixed code is read, never the ERP's own text.
async fn names_company(response: reqwest::Response) -> bool {
    #[derive(Deserialize)]
    struct Refusal {
        code: String,
    }
    let body = read_body(response, 16 * 1024).await.unwrap_or_default();
    serde_json::from_slice::<Refusal>(&body).is_ok_and(|refusal| refusal.code == "company")
}

fn http_failure(status: StatusCode, write: bool) -> ProviderError {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => ProviderError::Unauthorized,
        StatusCode::CONFLICT => ProviderError::Conflict,
        StatusCode::TOO_MANY_REQUESTS => ProviderError::RateLimited,
        status if write && (status == StatusCode::REQUEST_TIMEOUT || !status.is_client_error()) => {
            ProviderError::UncertainWrite
        }
        status if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT => {
            ProviderError::Unavailable
        }
        _ => ProviderError::InvalidRequest,
    }
}

impl Exchange for Https {
    /// Called by the Wasm host on its blocking worker.
    fn call(
        &self,
        operation: Operation,
        idempotency_key: Option<&str>,
        original: Option<&Original>,
        call: Call,
        deadline: Instant,
    ) -> CallResult {
        let endpoint = match permitted(&self.endpoints, operation, original, &call) {
            Ok(endpoint) => endpoint,
            Err(error) => return CallResult::Error(error),
        };
        tokio::runtime::Handle::current().block_on(async {
            tokio::select! {
                biased;
                () = cut(self.lifeline.clone()) => {
                    self.failed(Failure::Revoked);
                    CallResult::Error(ProviderError::Unavailable)
                }
                result = self.request(endpoint, idempotency_key, original, &call, deadline) => result,
            }
        })
    }
}

/// The endpoint for a guest's call, if the connection may send it.
pub(super) fn permitted<'a>(
    endpoints: &'a [Endpoint],
    operation: Operation,
    original: Option<&Original>,
    call: &Call,
) -> Result<&'a Endpoint, ProviderError> {
    let endpoint = endpoints
        .iter()
        .find(|endpoint| endpoint.name == call.endpoint && endpoint.operation == operation)
        .ok_or(ProviderError::Unauthorized)?;
    let shape = match (&call.body, original) {
        (None, None) => endpoint.method == Method::GET,
        (Some(body), None) => {
            endpoint.method == Method::POST
                && body.len() <= MAX_BODY
                && serde_json::from_str::<serde::de::IgnoredAny>(body).is_ok()
        }
        (None, Some(_)) => endpoint.method == Method::POST,
        (Some(_), Some(_)) => false,
    };
    let valid = shape
        && (operation == Operation::AttachOriginal) == original.is_some()
        && call.query.len() <= 16
        && call
            .query
            .iter()
            .all(|(key, value)| endpoint.query_fields.contains(key) && value.len() <= 4096);
    valid
        .then_some(endpoint)
        .ok_or(ProviderError::InvalidRequest)
}

/// Where to send a request. Only test builds change the address.
#[allow(
    clippy::unnecessary_wraps,
    reason = "Package tests refuse other addresses"
)]
fn address(url: Url) -> anyhow::Result<Url> {
    #[cfg(test)]
    let url = test_service::redirect(url);
    #[cfg(feature = "package-test")]
    let url = crate::test_endpoints::redirect(url)?;
    Ok(url)
}

/// Lets unit tests answer for an ERP address with a local HTTP service.
#[cfg(test)]
pub(crate) mod test_service {
    use super::*;

    static SERVICES: Mutex<BTreeMap<String, Url>> = Mutex::new(BTreeMap::new());

    /// Tests run in parallel, so each needs its own ERP address.
    pub fn register(origin: &str, service: Url) {
        let origin = Url::parse(origin).unwrap().origin().ascii_serialization();
        SERVICES.lock().unwrap().insert(origin, service);
    }

    pub(super) fn redirect(url: Url) -> Url {
        let origin = url.origin().ascii_serialization();
        let Some(mut service) = SERVICES.lock().unwrap().get(&origin).cloned() else {
            return url;
        };
        service.set_path(url.path());
        service.set_query(url.query());
        service
    }
}

fn clean_https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn backoff(attempt: u32) -> Duration {
    Duration::from_millis(100 << attempt)
}

fn retry_after(headers: &header::HeaderMap) -> Option<Duration> {
    let value = headers.get(header::RETRY_AFTER)?.to_str().ok()?;
    if let Ok(seconds) = value.trim().parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let date = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    Some(
        (date.to_utc() - chrono::Utc::now())
            .to_std()
            .unwrap_or_default(),
    )
}

fn transfer_failure(error: &reqwest::Error) -> Failure {
    if error.is_timeout() && !error.is_connect() {
        Failure::TimedOut
    } else {
        Failure::Unreachable
    }
}

async fn read_body(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>, Failure> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| transfer_failure(&error))?
    {
        if chunk.len() > limit - body.len() {
            return Err(Failure::UnreadableBody);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_redirected_write_has_an_uncertain_outcome() {
        assert_eq!(
            http_failure(StatusCode::SEE_OTHER, true),
            ProviderError::UncertainWrite
        );
        assert_eq!(
            http_failure(StatusCode::SEE_OTHER, false),
            ProviderError::InvalidRequest
        );
        assert_eq!(
            http_failure(StatusCode::REQUEST_TIMEOUT, true),
            ProviderError::UncertainWrite
        );
        assert_eq!(
            http_failure(StatusCode::BAD_REQUEST, true),
            ProviderError::InvalidRequest
        );
    }

    fn https(origin: &Url, endpoints: Vec<Endpoint>) -> anyhow::Result<Https> {
        let authorize = || Some(Scheme::Bearer.header("synthetic").unwrap());
        Https::new(
            origin,
            endpoints,
            Box::new(authorize),
            Observations::default(),
        )
    }

    fn endpoint(url: &str) -> Endpoint {
        Endpoint {
            name: "books".into(),
            operation: Operation::BookedTransactions,
            url: Url::parse(url).unwrap(),
            method: Method::GET,
            query_fields: HashSet::from(["page".into()]),
        }
    }

    #[tokio::test]
    async fn a_write_connection_failure_is_unavailable() {
        let origin = Url::parse("https://127.0.0.1:0").unwrap();
        let mut grant = endpoint("https://127.0.0.1:0/drafts");
        grant.method = Method::POST;
        grant.operation = Operation::UpsertInvoice;
        let transport = https(&origin, vec![grant]).unwrap();
        let call = Call {
            endpoint: "books".into(),
            query: BTreeMap::new(),
            body: Some("{}".into()),
        };
        let result = transport
            .request(
                &transport.endpoints[0],
                Some("key"),
                None,
                &call,
                Instant::now() + Duration::from_secs(3),
            )
            .await;
        assert!(matches!(
            result,
            CallResult::Error(ProviderError::Unavailable)
        ));
    }

    #[tokio::test]
    async fn failed_lookups_are_retried_but_writes_are_not() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        for (operation, method, body, attempts) in [
            (Operation::LookupInvoiceWrite, Method::GET, None, 3),
            (
                Operation::UpsertInvoice,
                Method::POST,
                Some("{}".to_owned()),
                1,
            ),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("https://{}", listener.local_addr().unwrap());
            let accepted = Arc::new(AtomicUsize::new(0));
            let count = accepted.clone();
            // Dropping each connection fails its TLS handshake.
            let server = tokio::spawn(async move {
                while listener.accept().await.is_ok() {
                    count.fetch_add(1, Ordering::SeqCst);
                }
            });
            let mut grant = endpoint(&format!("{url}/drafts"));
            grant.operation = operation;
            grant.method = method;
            let transport = https(&Url::parse(&url).unwrap(), vec![grant]).unwrap();
            let call = Call {
                endpoint: "books".into(),
                query: BTreeMap::new(),
                body,
            };
            let result = transport
                .request(
                    &transport.endpoints[0],
                    Some("key"),
                    None,
                    &call,
                    Instant::now() + Duration::from_secs(5),
                )
                .await;
            server.abort();
            assert!(matches!(
                result,
                CallResult::Error(ProviderError::Unavailable)
            ));
            assert_eq!(accepted.load(Ordering::SeqCst), attempts, "{operation:?}");
        }
    }

    #[test]
    fn keyed_operations_require_their_own_http_method() {
        let origin = Url::parse("https://erp.example.test").unwrap();
        for (operation, method, valid) in [
            (Operation::LookupInvoiceWrite, Method::GET, true),
            (Operation::LookupInvoiceWrite, Method::POST, false),
            (Operation::UpsertInvoice, Method::POST, true),
            (Operation::UpsertInvoice, Method::GET, false),
        ] {
            let mut grant = endpoint("https://erp.example.test/drafts");
            grant.operation = operation;
            grant.method = method.clone();
            assert_eq!(
                https(&origin, vec![grant]).is_ok(),
                valid,
                "{operation:?} {method}"
            );
        }
    }

    #[test]
    fn manifest_endpoints_stay_on_the_configured_origin() {
        let origin = Url::parse("https://erp.example.test").unwrap();
        let definition = |path: &str, operation: &str, method: &str| {
            serde_json::json!({"endpoints": [{
                "name": "test", "operation": operation, "method": method, "path": path,
                "queryFields": ["invoice"]
            }]})
        };
        let valid = definition("/api/billcraft/original", "attach_original", "POST");
        validate_grants(&valid).unwrap();
        let endpoints = granted(&valid, &origin).unwrap();
        assert_eq!(
            endpoints[0].url.as_str(),
            "https://erp.example.test/api/billcraft/original"
        );
        assert!(https(&origin, endpoints).is_ok());
        for path in [
            "",
            "relative",
            "//another.example.test/path",
            "https://another.example.test/path",
            "/a/../b",
            "/a/%2e%2e/b",
            "/a\\b",
            "/a?key=value",
            "/a#fragment",
        ] {
            assert!(
                validate_grants(&definition(path, "read_invoice", "GET")).is_err(),
                "{path}"
            );
        }
        for (operation, method) in [
            ("upsert_invoice", "GET"),
            ("attach_original", "GET"),
            ("lookup_invoice_write", "POST"),
            ("read_invoice", "DELETE"),
            ("post_payment", "POST"),
        ] {
            assert!(
                validate_grants(&definition("/path", operation, method)).is_err(),
                "{operation} {method}"
            );
        }
    }

    #[test]
    fn manifests_choose_a_known_authorization_scheme() {
        let definition = |authorization: serde_json::Value| serde_json::json!({"endpoints": [], "authorization": authorization});
        for (scheme, expected) in [
            ("bearer", "Bearer key:secret"),
            ("token", "token key:secret"),
        ] {
            let definition = definition(scheme.into());
            validate_grants(&definition).unwrap();
            let header = Scheme::declared(&definition).unwrap().header("key:secret");
            let header = header.unwrap();
            assert_eq!(header, expected);
            assert!(header.is_sensitive());
        }
        let default = Scheme::declared(&serde_json::json!({"endpoints": []})).unwrap();
        assert_eq!(default, Scheme::Bearer);
        for invalid in ["basic".into(), serde_json::Value::Null, 1.into()] {
            assert!(validate_grants(&definition(invalid)).is_err());
        }
        for secret in ["", " ", "line\nbreak"] {
            let error = Scheme::Bearer.header(secret).unwrap_err();
            assert_eq!(
                error.to_string(),
                "Invalid financial integration credential"
            );
        }
    }

    #[test]
    fn uploads_send_the_pdf_with_its_digest_and_key() {
        let origin = Url::parse("https://erp.example.test").unwrap();
        let mut grant = endpoint("https://erp.example.test/files");
        grant.operation = Operation::AttachOriginal;
        grant.method = Method::POST;
        let transport = https(&origin, vec![grant]).unwrap();
        let original = Original {
            bytes: b"%PDF-1.7"[..].into(),
            sha256: [0; 32],
        };
        let call = Call {
            endpoint: "books".into(),
            query: BTreeMap::from([("invoice".into(), "erp invoice".into())]),
            body: None,
        };
        let request = transport
            .prepare(
                &transport.endpoints[0],
                transport.endpoints[0].url.clone(),
                (transport.authorize)().unwrap(),
                Some("key"),
                Some(&original),
                &call,
            )
            .build()
            .unwrap();
        assert_eq!(
            request.url().as_str(),
            "https://erp.example.test/files?invoice=erp+invoice"
        );
        assert_eq!(request.body().unwrap().as_bytes().unwrap(), b"%PDF-1.7");
        for (name, value) in [
            ("content-type", "application/pdf"),
            ("idempotency-key", "key"),
            (
                "content-digest",
                "sha-256=:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=:",
            ),
            ("authorization", "Bearer synthetic"),
        ] {
            assert_eq!(request.headers()[name], value, "{name}");
        }
    }

    #[test]
    fn only_uploads_carry_an_original() {
        let origin = Url::parse("https://erp.example.test").unwrap();
        let original = Original {
            bytes: b"%PDF-1.7"[..].into(),
            sha256: [0; 32],
        };
        for (operation, original, body) in [
            (Operation::AttachOriginal, None, None),
            (
                Operation::AttachOriginal,
                Some(&original),
                Some("{}".to_owned()),
            ),
            (Operation::UpsertInvoice, Some(&original), None),
        ] {
            let mut grant = endpoint("https://erp.example.test/files");
            grant.operation = operation;
            grant.method = Method::POST;
            let call = Call {
                endpoint: "books".into(),
                query: BTreeMap::new(),
                body,
            };
            let result = https(&origin, vec![grant]).unwrap().call(
                operation,
                Some("key"),
                original,
                call,
                Instant::now(),
            );
            assert!(matches!(
                result,
                CallResult::Error(ProviderError::InvalidRequest)
            ));
        }
    }

    #[test]
    fn grants_bind_exact_origins_operations_and_query_fields() {
        let origin = Url::parse("https://erp.example.test").unwrap();
        for invalid in [
            "http://erp.example.test/books",
            "https://another.example.test/books",
            "https://erp.example.test:8443/books",
            "https://user:pass@erp.example.test/books",
            "https://erp.example.test/books#fragment",
            "https://erp.example.test/books?page=fixed",
        ] {
            assert!(
                https(&origin, vec![endpoint(invalid)]).is_err(),
                "{invalid}"
            );
        }
        let transport = https(&origin, vec![endpoint("https://erp.example.test/books")]).unwrap();
        let call = || Call {
            endpoint: "books".into(),
            query: BTreeMap::new(),
            body: None,
        };
        assert!(matches!(
            transport.call(
                Operation::UpsertInvoice,
                Some("key"),
                None,
                call(),
                Instant::now()
            ),
            CallResult::Error(ProviderError::Unauthorized)
        ));
        let mut call = call();
        call.query.insert("rogue".into(), "anything".into());
        assert!(matches!(
            transport.call(
                Operation::BookedTransactions,
                None,
                None,
                call,
                Instant::now()
            ),
            CallResult::Error(ProviderError::InvalidRequest)
        ));
    }
}
