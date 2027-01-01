//! HTTP transport for automation: no cookie login, redirect following, or raw server errors.
use crate::{
    api_auth::Secret,
    cli_error::{fail, CliError, ErrorKind::*},
    cli_profiles::Profile,
};
use anyhow::{ensure, Result};
use reqwest::{header, Method};
use serde_json::Value;
use std::time::Duration;

pub struct ApiClient {
    http: reqwest::Client,
    base: String,
    org: String,
    secret: Secret,
}
impl ApiClient {
    pub fn new(profile: &Profile, secret: Secret) -> Result<Self> {
        let base = crate::instances::instance_url(&profile.url)?;
        let url = reqwest::Url::parse(&base)?;
        let host = url.host_str().unwrap_or("");
        let loopback = host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        ensure!(
            url.scheme() == "https" || loopback,
            "Credentials require HTTPS (HTTP is allowed only on loopback)"
        );
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(65));
        // The loopback HTTP exception must never route plaintext credentials via a proxy.
        if loopback {
            builder = builder.no_proxy();
        }
        let http = builder.build()?;
        Ok(Self {
            http,
            base,
            org: profile.org.clone(),
            secret,
        })
    }
    fn request(&self, method: Method, path: &str) -> Result<reqwest::RequestBuilder> {
        let mut token = header::HeaderValue::from_str(&format!("Bearer {}", self.secret.expose()))
            .map_err(|_| anyhow::anyhow!("Invalid credential"))?;
        token.set_sensitive(true);
        Ok(self
            .http
            .request(method, format!("{}{path}", self.base))
            .header(header::AUTHORIZATION, token)
            .header("X-Org", &self.org))
    }
    async fn response(&self, request: reqwest::RequestBuilder) -> Result<Value> {
        let response = send(request).await?;
        let status = response.status();
        if !status.is_success() {
            // Remote error bodies are never echoed: they could reflect request data.
            let code = status.as_u16();
            let (kind, what) = match code {
                401 => (Auth, "Credential was rejected"),
                403 => (
                    Auth,
                    "Credential is not permitted for this command or organization",
                ),
                404 => (NotFound, "Not found on the selected server"),
                409 => (Conflict, "A collection is already running"),
                300..=399 => (
                    Server,
                    "Server answered with a redirect; check the profile URL",
                ),
                400..=499 => (Rejected, "Server rejected request"),
                _ => (Server, "Server failed to handle the request"),
            };
            return fail(kind, format!("{what} (HTTP {code})"));
        }
        // The client timeout also covers reading the body: a stalled or dropped body is a
        // network failure (retryable); only a complete but unparseable one is the server's fault.
        let body = response
            .bytes()
            .await
            .map_err(|_| CliError::new(Network, "Lost connection to the selected server"))?;
        self.parsed(&body)
    }
    fn parsed(&self, body: &[u8]) -> Result<Value> {
        let mut value: Value = serde_json::from_slice(body)
            .map_err(|_| CliError::new(Server, "Invalid server response"))?;
        redact(&mut value, self.secret.expose());
        Ok(value)
    }
    /// Like `json`, but a refusal says the reason that BillCraft gave, because the next step
    /// depends on it. Only that one field is used, and never with the credential.
    pub async fn explained(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        let mut request = self.request(method, path)?;
        if let Some(body) = body {
            request = request.json(&body);
        }
        let body = self.explained_bytes(request).await?;
        self.parsed(&body)
    }
    pub async fn download(&self, path: &str) -> Result<Vec<u8>> {
        self.explained_bytes(self.request(Method::GET, path)?).await
    }
    /// A page of a document as a picture, and how many pages can be shown.
    #[cfg(unix)]
    pub async fn page(&self, document: &str, page: u32) -> Result<(Vec<u8>, u32)> {
        let path = format!("/api/documents/{document}/payment/pages/{page}");
        let response = self.explained_response(self.request(Method::GET, &path)?);
        let response = response.await?;
        let pages = response.headers().get("x-document-pages");
        let pages = pages.and_then(|pages| pages.to_str().ok()?.parse().ok());
        Ok((body(response).await?, pages.unwrap_or(page)))
    }
    async fn explained_bytes(&self, request: reqwest::RequestBuilder) -> Result<Vec<u8>> {
        body(self.explained_response(request).await?).await
    }
    async fn explained_response(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response> {
        let response = send(request).await?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let code = status.as_u16();
        let (kind, what) = match code {
            401 => (Auth, "Credential was rejected"),
            403 => (Auth, "Credential is not permitted for this command"),
            404 => (NotFound, "Not found on the selected server"),
            409 => (Conflict, "It changed in the meantime"),
            300..=399 => (
                Server,
                "Server answered with a redirect; check the profile URL",
            ),
            400..=499 => (Rejected, "Server rejected request"),
            _ => (Server, "Server failed to handle the request"),
        };
        let reason = match code {
            300..=399 | 401 => None,
            _ => response
                .bytes()
                .await
                .ok()
                .and_then(|body| reason(&body, self.secret.expose())),
        };
        let what = reason.unwrap_or_else(|| what.into());
        fail(kind, format!("{what} (HTTP {code})"))
    }
    pub async fn json(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        let request = self.request(method, path)?;
        self.response(if let Some(body) = body {
            request.json(&body)
        } else {
            request
        })
        .await
    }
    pub async fn upload(
        &self,
        file: &std::path::Path,
        metadata: Option<&std::path::Path>,
        auto_export: bool,
    ) -> Result<Value> {
        let bytes = std::fs::read(file).map_err(|_| CliError::new(Usage, "Could not read PDF"))?;
        if bytes.len() > 20 << 20 || !bytes.starts_with(b"%PDF-") {
            return fail(Usage, "Send a PDF up to 20 MiB");
        }
        let part = reqwest::multipart::Part::bytes(bytes)
            .file_name("invoice.pdf")
            .mime_str("application/pdf")?;
        let mut form = reqwest::multipart::Form::new().part("file", part);
        if let Some(path) = metadata {
            let bytes = std::fs::read(path)
                .map_err(|_| CliError::new(Usage, "Could not read metadata file"))?;
            if bytes.len() > 16 << 10 {
                return fail(Usage, "Metadata may be up to 16 KiB");
            }
            let mut metadata: crate::scan::Metadata = serde_json::from_slice(&bytes)
                .map_err(|_| CliError::new(Usage, "Invalid scan metadata"))?;
            metadata
                .validate()
                .map_err(|_| CliError::new(Usage, "Invalid scan metadata"))?;
            form = form.text("metadata", serde_json::to_string(&metadata)?);
        }
        self.response(
            self.request(
                Method::POST,
                if auto_export {
                    "/api/documents/upload?mode=scan&auto_export=true"
                } else {
                    "/api/documents/upload?mode=scan"
                },
            )?
            .multipart(form),
        )
        .await
    }
}
async fn body(response: reqwest::Response) -> Result<Vec<u8>> {
    let lost = |_| CliError::new(Network, "Lost connection to the selected server");
    Ok(response.bytes().await.map_err(lost)?.into())
}
async fn send(request: reqwest::RequestBuilder) -> Result<reqwest::Response> {
    let response = request.send().await;
    Ok(response.map_err(|_| CliError::new(Network, "Could not reach the selected server"))?)
}

/// The `error` text of a BillCraft answer, if it is a short line.
fn reason(body: &[u8], secret: &str) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let text = value["error"].as_str()?.replace(secret, "[REDACTED]");
    let short = !text.is_empty() && text.len() <= 500 && !text.chars().any(char::is_control);
    short.then_some(text)
}

fn redact(value: &mut Value, secret: &str) {
    match value {
        Value::String(s) => *s = s.replace(secret, "[REDACTED]"),
        Value::Array(values) => values.iter_mut().for_each(|v| redact(v, secret)),
        Value::Object(object) => {
            let old = std::mem::take(object);
            for (key, mut v) in old {
                redact(&mut v, secret);
                object.insert(key.replace(secret, "[REDACTED]"), v);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        routing::{get, post},
        Router,
    };
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    #[test]
    fn a_reason_is_one_short_line_without_the_credential() {
        let read = |body: &str| reason(body.as_bytes(), "secret");
        assert_eq!(
            read(r#"{"error":"Bad secret here"}"#).as_deref(),
            Some("Bad [REDACTED] here")
        );
        assert_eq!(read(r#"{"error":"two\nlines"}"#), None);
        assert_eq!(read(r#"{"error":["x"]}"#), None);
        assert_eq!(read("<html>"), None);
        assert_eq!(read(&format!(r#"{{"error":"{}"}}"#, "x".repeat(501))), None);
    }
    async fn serve(router: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        (base, task)
    }
    fn profile(url: String) -> Profile {
        Profile {
            url,
            org: "selected-org".into(),
            credential_env: None,
            credential_file: None,
        }
    }
    #[tokio::test]
    async fn sends_bearer_and_org_and_redacts_reflected_secrets() -> Result<()> {
        let router = Router::new().route(
            "/api/run",
            get(|headers: axum::http::HeaderMap| async move {
                assert_eq!(headers["x-org"], "selected-org");
                assert_eq!(headers["authorization"], "Bearer sentinel-secret");
                axum::Json(serde_json::json!({"sentinel-secret": ["reflected sentinel-secret"]}))
            }),
        );
        let (base, task) = serve(router).await;
        let client = ApiClient::new(&profile(base), Secret::new("sentinel-secret".into())?)?;
        let value = client.json(Method::GET, "/api/run", None).await?;
        assert_eq!(
            value,
            serde_json::json!({"[REDACTED]": ["reflected [REDACTED]"]})
        );
        task.abort();
        Ok(())
    }
    #[tokio::test]
    async fn http_failures_map_to_stable_error_kinds() -> Result<()> {
        use crate::cli_error::{kind_of, ErrorKind};
        use axum::{extract::Path, http::StatusCode};
        let (base, task) = serve(Router::new().route(
            "/status/{code}",
            get(|Path(code): Path<u16>| async move {
                (StatusCode::from_u16(code).unwrap(), "sentinel-secret")
            }),
        ))
        .await;
        let client = ApiClient::new(&profile(base), Secret::new("sentinel-secret".into())?)?;
        for (code, kind) in [
            (400, ErrorKind::Rejected),
            (401, ErrorKind::Auth),
            (403, ErrorKind::Auth),
            (404, ErrorKind::NotFound),
            (409, ErrorKind::Conflict),
            (500, ErrorKind::Server),
            (503, ErrorKind::Server),
        ] {
            let error = client
                .json(Method::GET, &format!("/status/{code}"), None)
                .await
                .unwrap_err();
            assert_eq!(kind_of(&error), kind, "HTTP {code}");
            assert!(error.to_string().contains(&code.to_string()));
            assert!(!error.to_string().contains("sentinel-secret"));
        }
        task.abort();
        let unreachable = ApiClient::new(
            &profile("http://127.0.0.1:1".into()),
            Secret::new("secret".into())?,
        )?;
        let error = unreachable
            .json(Method::GET, "/api/run", None)
            .await
            .unwrap_err();
        assert_eq!(kind_of(&error), ErrorKind::Network);
        Ok(())
    }
    #[tokio::test]
    async fn truncated_bodies_are_network_errors_and_garbage_is_a_server_error() -> Result<()> {
        use crate::cli_error::{kind_of, ErrorKind};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for (body, kind) in [
            // Promises 100 bytes, sends 4, then closes: the connection was lost mid-body.
            ("Content-Length: 100\r\n\r\n{\"a\"", ErrorKind::Network),
            ("Content-Length: 3\r\n\r\nnot", ErrorKind::Server),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let base = format!("http://{}", listener.local_addr()?);
            let task = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 4096];
                let _ = socket.read(&mut request).await;
                let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n";
                socket
                    .write_all(format!("{head}{body}").as_bytes())
                    .await
                    .unwrap();
            });
            let client = ApiClient::new(&profile(base), Secret::new("secret".into())?)?;
            let error = client
                .json(Method::GET, "/api/run", None)
                .await
                .unwrap_err();
            assert_eq!(kind_of(&error), kind, "{body:?}");
            task.await?;
        }
        Ok(())
    }
    #[tokio::test]
    async fn refuses_redirects_and_does_not_echo_remote_error_bodies() -> Result<()> {
        let hit = Arc::new(AtomicBool::new(false));
        let hit_target = hit.clone();
        let (target, target_task) = serve(Router::new().route(
            "/",
            get(move || {
                let hit = hit_target.clone();
                async move {
                    hit.store(true, Ordering::SeqCst);
                    "sentinel-secret"
                }
            }),
        ))
        .await;
        let (base, task) = serve(Router::new().route(
            "/api/run",
            get(move || {
                let target = target.clone();
                async move {
                    (
                        axum::http::StatusCode::TEMPORARY_REDIRECT,
                        [("location", target)],
                        "sentinel-secret",
                    )
                }
            }),
        ))
        .await;
        let client = ApiClient::new(&profile(base), Secret::new("sentinel-secret".into())?)?;
        let error = client
            .json(Method::GET, "/api/run", None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("307"));
        assert!(!format!("{error:?}").contains("sentinel-secret"));
        assert!(!hit.load(Ordering::SeqCst));
        task.abort();
        target_task.abort();
        Ok(())
    }
    #[tokio::test]
    async fn scan_upload_sends_multipart_metadata_without_a_read_probe() -> Result<()> {
        let (base, task) = serve(Router::new().route(
            "/api/documents/upload",
            post(
                |headers: axum::http::HeaderMap, body: axum::body::Bytes| async move {
                    assert_eq!(headers["x-org"], "selected-org");
                    let body = String::from_utf8_lossy(&body);
                    assert!(body.contains("%PDF-1.7"));
                    assert!(body.contains("name=\"metadata\""));
                    axum::Json(serde_json::json!({"id":"uploaded"}))
                },
            ),
        ))
        .await;
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("invoice.pdf");
        let metadata = dir.path().join("metadata.json");
        std::fs::write(&file, "%PDF-1.7\nminimal")?;
        std::fs::write(&metadata, r#"{"vendor":"Example"}"#)?;
        let client = ApiClient::new(&profile(base), Secret::new("upload-only".into())?)?;
        assert_eq!(
            client.upload(&file, Some(&metadata), false).await?["id"],
            "uploaded"
        );
        task.abort();
        assert!(ApiClient::new(
            &profile("http://remote.example".into()),
            Secret::new("secret".into())?
        )
        .is_err());
        Ok(())
    }
}
