use super::contract::{Operation, ProviderError};
use reqwest::{header, Client, Method, StatusCode, Url};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

pub(super) const MAX_BODY: usize = 512 * 1024;
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(8);
/// Uploading an original takes longer than exchanging JSON.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(100);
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
    pub authorization: header::HeaderValue,
}

/// An endpoint that a package declares. The administrator supplies the origin.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct EndpointGrant {
    pub name: String,
    pub operation: Operation,
    pub method: GrantMethod,
    pub path: String,
    #[serde(default)]
    pub query_fields: HashSet<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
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

/// The endpoints in a package manifest, bound to an origin.
pub fn granted(
    definition: &serde_json::Value,
    origin: &Url,
    authorization: &header::HeaderValue,
) -> anyhow::Result<Vec<Endpoint>> {
    let grants = Vec::<EndpointGrant>::deserialize(&definition["endpoints"])
        .map_err(|error| anyhow::anyhow!("Invalid financial integration endpoints: {error}"))?;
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
                authorization: authorization.clone(),
            })
        })
        .collect()
}

/// Checks a manifest's endpoints without a connection.
pub fn validate_grants(definition: &serde_json::Value) -> anyhow::Result<()> {
    let origin = Url::parse("https://erp.invalid")?;
    let authorization = header::HeaderValue::from_static("none");
    check_endpoints(&origin, &granted(definition, &origin, &authorization)?)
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
                && (endpoint.operation != Operation::LookupInvoiceWrite
                    || endpoint.method == Method::GET),
            "Invalid financial integration endpoint grant"
        );
    }
    Ok(())
}

pub struct Https {
    client: Client,
    endpoints: Vec<Endpoint>,
}

impl Https {
    pub fn new(origin: &Url, mut endpoints: Vec<Endpoint>) -> anyhow::Result<Self> {
        anyhow::ensure!(
            clean_https(origin) && origin.path() == "/" && origin.query().is_none(),
            "Invalid financial integration HTTPS origin"
        );
        check_endpoints(origin, &endpoints)?;
        for endpoint in &mut endpoints {
            endpoint.authorization.set_sensitive(true);
        }
        let client = Client::builder()
            .https_only(true)
            .no_proxy()
            .referer(false)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(3))
            .build()
            .map_err(|_| anyhow::anyhow!("Could not initialize financial integration HTTPS"))?;
        Ok(Self { client, endpoints })
    }

    fn prepare(
        &self,
        endpoint: &Endpoint,
        key: Option<&str>,
        original: Option<&Original>,
        call: &Call,
    ) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .request(endpoint.method.clone(), endpoint.url.clone())
            .header(header::AUTHORIZATION, endpoint.authorization.clone())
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
        let attempt_timeout = if original.is_some() {
            UPLOAD_TIMEOUT
        } else {
            ATTEMPT_TIMEOUT
        };
        let attempts = if write { 1 } else { 3 };
        for attempt in 0..attempts {
            let time = deadline.saturating_duration_since(Instant::now());
            if time.is_zero() {
                break;
            }
            let request = self
                .prepare(endpoint, key, original, call)
                .timeout(time.min(attempt_timeout));
            let (error, delay) = match request.send().await {
                Ok(response) if response.status().is_success() => {
                    let result = read_body(response).await;
                    return match result {
                        Ok(body) => CallResult::Ok(body),
                        Err(()) if write => CallResult::Error(ProviderError::UncertainWrite),
                        Err(()) => CallResult::Error(ProviderError::Unavailable),
                    };
                }
                Ok(response) => {
                    let error = http_failure(response.status(), write);
                    (error, retry_after(response.headers(), attempt))
                }
                Err(error) if write && !error.is_connect() => {
                    return CallResult::Error(ProviderError::UncertainWrite);
                }
                Err(_) => (ProviderError::Unavailable, backoff(attempt)),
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
        tokio::runtime::Handle::current().block_on(self.request(
            endpoint,
            idempotency_key,
            original,
            &call,
            deadline,
        ))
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

fn retry_after(headers: &header::HeaderMap, attempt: u32) -> Duration {
    let Some(value) = headers
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
    else {
        return backoff(attempt);
    };
    if let Ok(seconds) = value.trim().parse::<u64>() {
        return Duration::from_secs(seconds);
    }
    chrono::DateTime::parse_from_rfc2822(value)
        .ok()
        .and_then(|date| (date.to_utc() - chrono::Utc::now()).to_std().ok())
        .unwrap_or_else(|| backoff(attempt))
}

async fn read_body(mut response: reqwest::Response) -> Result<String, ()> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        if chunk.len() > MAX_BODY - body.len() {
            return Err(());
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).map_err(|_| ())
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

    fn endpoint(url: &str) -> Endpoint {
        Endpoint {
            name: "books".into(),
            operation: Operation::BookedTransactions,
            url: Url::parse(url).unwrap(),
            method: Method::GET,
            query_fields: HashSet::from(["page".into()]),
            authorization: header::HeaderValue::from_static("Bearer synthetic"),
        }
    }

    #[tokio::test]
    async fn a_write_connection_failure_is_unavailable() {
        let origin = Url::parse("https://127.0.0.1:0").unwrap();
        let mut grant = endpoint("https://127.0.0.1:0/drafts");
        grant.method = Method::POST;
        grant.operation = Operation::UpsertInvoice;
        let transport = Https::new(&origin, vec![grant]).unwrap();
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
            let transport = Https::new(&Url::parse(&url).unwrap(), vec![grant]).unwrap();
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
                Https::new(&origin, vec![grant]).is_ok(),
                valid,
                "{operation:?} {method}"
            );
        }
    }

    #[test]
    fn manifest_endpoints_stay_on_the_configured_origin() {
        let origin = Url::parse("https://erp.example.test").unwrap();
        let authorization = header::HeaderValue::from_static("Bearer synthetic");
        let definition = |path: &str, operation: &str, method: &str| {
            serde_json::json!({"endpoints": [{
                "name": "test", "operation": operation, "method": method, "path": path,
                "queryFields": ["invoice"]
            }]})
        };
        let valid = definition("/api/billcraft/original", "attach_original", "POST");
        validate_grants(&valid).unwrap();
        let endpoints = granted(&valid, &origin, &authorization).unwrap();
        assert_eq!(
            endpoints[0].url.as_str(),
            "https://erp.example.test/api/billcraft/original"
        );
        assert!(Https::new(&origin, endpoints).is_ok());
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
    fn uploads_send_the_pdf_with_its_digest_and_key() {
        let origin = Url::parse("https://erp.example.test").unwrap();
        let mut grant = endpoint("https://erp.example.test/files");
        grant.operation = Operation::AttachOriginal;
        grant.method = Method::POST;
        let transport = Https::new(&origin, vec![grant]).unwrap();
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
            .prepare(&transport.endpoints[0], Some("key"), Some(&original), &call)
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
            let result = Https::new(&origin, vec![grant]).unwrap().call(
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
                Https::new(&origin, vec![endpoint(invalid)]).is_err(),
                "{invalid}"
            );
        }
        let transport =
            Https::new(&origin, vec![endpoint("https://erp.example.test/books")]).unwrap();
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
