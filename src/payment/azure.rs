//! Azure Document Intelligence prebuilt-layout. F0 cannot silently truncate long PDFs.
use super::{
    layout::{self, Line, Page},
    ocr::{OcrProvider, OcrRequest, Permit, Submit},
    transport, Analysis, Settings,
};
use anyhow::{ensure, Context, Result};
use base64::Engine;
use serde_json::{json, Value};
use std::time::Duration;
const MODEL: &str = "azure:prebuilt-layout:2024-11-30";
const PATH: &str = "/documentintelligence/documentModels/prebuilt-layout/analyzeResults/";
pub(super) struct Azure;

impl OcrProvider for Azure {
    async fn extract(request: OcrRequest<'_>) -> Result<Analysis> {
        let OcrRequest {
            pdf,
            pages,
            settings,
            resume,
            persist,
            permit,
            submit,
        } = request;
        let key = settings.key().context("Azure API key is not configured")?;
        let root = Settings::azure_url(&settings.azure_endpoint)?;
        run(
            &transport::client()?,
            &root,
            &key,
            pdf,
            pages,
            resume,
            persist,
            Duration::from_secs(1),
            permit,
            submit,
        )
        .await
    }
}

pub fn operation_url(root: &reqwest::Url, raw: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(raw)
        .map_err(|_| anyhow::anyhow!("Invalid Azure operation location"))?;
    ensure!(
        raw.len() <= 2048
            && url.origin() == root.origin()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.path().starts_with(PATH)
            && url.path().len() > PATH.len()
            && url
                .query_pairs()
                .all(|(k, v)| k == "api-version" && v == "2024-11-30"),
        "Azure operation location does not match configured resource"
    );
    Ok(url)
}
#[allow(clippy::too_many_arguments)]
async fn run(
    client: &reqwest::Client,
    root: &reqwest::Url,
    key: &str,
    pdf: &[u8],
    pages: u32,
    resume: Option<&str>,
    persist: impl Fn(&str) -> Result<()>,
    minimum_delay: Duration,
    permit: Permit<'_>,
    submit: Submit<'_>,
) -> Result<Analysis> {
    permit()?;
    let mut delay = minimum_delay;
    let operation = if let Some(location) = resume {
        operation_url(root, location)?
    } else {
        let url = root.join(
            "/documentintelligence/documentModels/prebuilt-layout:analyze?api-version=2024-11-30",
        )?;
        let content = base64::engine::general_purpose::STANDARD.encode(pdf);
        let request = client
            .post(url)
            .header("Ocp-Apim-Subscription-Key", key)
            .json(&json!({"base64Source": content}))
            .build()
            .context("Could not prepare the Azure request")?;
        // Encoding a PDF takes a moment, so these checks come right before it is sent.
        permit()?;
        submit(pages)?;
        let response = client.execute(request).await.map_err(|_| {
            anyhow::anyhow!(
                "Azure submission outcome unknown; retry manually to avoid duplicate charges"
            )
        })?;
        transport::check_key(response.status(), "Azure")?;
        ensure!(
            response.status() == reqwest::StatusCode::ACCEPTED,
            "Azure returned HTTP {}; verify credentials, quota and configuration before retrying",
            response.status().as_u16()
        );
        delay = retry_after(response.headers(), minimum_delay);
        let location = response
            .headers()
            .get("Operation-Location")
            .and_then(|v| v.to_str().ok())
            .context(
                "Azure did not return an operation location; request may have been accepted",
            )?;
        let operation = operation_url(root, location)?;
        persist(operation.as_str())?;
        operation
    };
    for _ in 0..60 {
        tokio::time::sleep(delay).await;
        permit()?;
        let response = client
            .get(operation.clone())
            .header("Ocp-Apim-Subscription-Key", key)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Azure polling failed; saved operation can be resumed"))?;
        if matches!(response.status().as_u16(), 404 | 410) {
            persist("")?;
            anyhow::bail!("Azure operation expired or was not found. The next explicit retry submits a new potentially billable analysis.");
        }
        delay = retry_after(response.headers(), minimum_delay);
        let response = transport::json(response, "Azure").await?;
        match response["status"].as_str() {
            Some("succeeded") => return parse_response(&response, pages),
            Some("running" | "notStarted") => {}
            Some("failed" | "canceled") => {
                persist("")?;
                anyhow::bail!("Azure analysis failed; inspect your resource before retrying")
            }
            _ => anyhow::bail!("Unknown Azure operation status; saved operation retained"),
        }
    }
    anyhow::bail!("Azure polling deadline reached; saved operation retained")
}
fn retry_after(headers: &reqwest::header::HeaderMap, minimum: Duration) -> Duration {
    headers
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .map(|seconds| Duration::from_secs(seconds.clamp(1, 240)))
        .unwrap_or(minimum)
}
pub fn parse_response(response: &Value, expected: u32) -> Result<Analysis> {
    let pages = response["analyzeResult"]["pages"]
        .as_array()
        .context("Azure response has no page evidence")?;
    ensure!(pages.len() <= 20, "Too many Azure pages");
    let mut result = vec![];
    for page in pages {
        let number = page["pageNumber"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .context("Invalid Azure page number")?;
        let width = page["width"].as_f64().unwrap_or(0.);
        let height = page["height"].as_f64().unwrap_or(0.);
        let mut lines = vec![];
        for line in page["lines"].as_array().into_iter().flatten() {
            let text = line["content"]
                .as_str()
                .context("Missing Azure line text")?
                .to_owned();
            let points = line["polygon"]
                .as_array()
                .and_then(|a| a.iter().map(Value::as_f64).collect::<Option<Vec<_>>>())
                .unwrap_or_default();
            let (pairs, remainder) = points.as_chunks::<2>();
            let points: Vec<_> = if remainder.is_empty() {
                pairs.iter().map(|p| (p[0], p[1])).collect()
            } else {
                vec![]
            };
            lines.push(Line {
                text,
                region: layout::bounds(&points, width, height),
            });
        }
        result.push(Page { number, lines });
    }
    layout::analyze(result, expected, MODEL.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::post, Json, Router};
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    };

    #[tokio::test]
    async fn dispatch_resumes_saved_operation_without_reserving_pages() -> Result<()> {
        const KEY_ENV: &str = "BC_AZURE_OCR_RESUME_TEST_KEY";
        const TEST: &str =
            "payment::azure::tests::dispatch_resumes_saved_operation_without_reserving_pages";
        if std::env::var_os(KEY_ENV).is_none() {
            // Give the test a dummy credential without changing the parallel runner's environment.
            let status = tokio::process::Command::new(std::env::current_exe()?)
                .args(["--exact", TEST])
                .env(KEY_ENV, "unused-test-key")
                .status()
                .await?;
            ensure!(status.success(), "Azure resume test subprocess failed");
            return Ok(());
        }

        let endpoint = "https://test.cognitiveservices.azure.com";
        let operation = format!("{endpoint}{PATH}test?api-version=2024-11-30");
        let settings = Settings {
            enabled: true,
            provider: super::super::Provider::Azure,
            key_env: KEY_ENV.into(),
            azure_endpoint: endpoint.into(),
            ..Default::default()
        };
        let revoked = AtomicBool::new(false);
        let permit = || {
            ensure!(
                !revoked.load(Ordering::Relaxed),
                "test poll permission revoked"
            );
            Ok(())
        };
        let result = super::super::ocr::extract(OcrRequest {
            pdf: b"%PDF-1.7",
            pages: 1,
            settings: &settings,
            resume: Some(&operation),
            persist: &|_| panic!("resume must not persist a new operation"),
            permit: &permit,
            submit: &|_| panic!("resume must not reserve pages for a new upload"),
        });
        tokio::pin!(result);
        // The resumed job waits for its first poll. A fresh upload would already reserve pages.
        assert!(futures_util::poll!(result.as_mut()).is_pending());
        revoked.store(true, Ordering::Relaxed);
        assert_eq!(
            result.await.unwrap_err().to_string(),
            "test poll permission revoked"
        );
        Ok(())
    }

    #[tokio::test]
    async fn submit_persists_operation_and_resume_only_polls() -> Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let root: reqwest::Url = format!("http://{}/", listener.local_addr()?).parse()?;
        let operation = format!(
            "{}{PATH}test?api-version=2024-11-30",
            root.as_str().trim_end_matches('/')
        );
        let submits = Arc::new(AtomicUsize::new(0));
        let posts = submits.clone();
        let op = operation.clone();
        let router=Router::new().route("/documentintelligence/documentModels/prebuilt-layout:analyze",post(move |headers:axum::http::HeaderMap,Json(body):Json<Value>|{let posts=posts.clone();let op=op.clone();async move{
            posts.fetch_add(1,Ordering::SeqCst);assert_eq!(headers["ocp-apim-subscription-key"],"secret");assert!(body["base64Source"].is_string());
            (axum::http::StatusCode::ACCEPTED,[("Operation-Location",op)],"")
        }})).route("/documentintelligence/documentModels/prebuilt-layout/analyzeResults/test",axum::routing::get(||async{Json(json!({"status":"succeeded","analyzeResult":{"pages":[{"pageNumber":1,"lines":[{"content":"Zahlungsanweisung"},{"content":"Betrag: 12,30"}]}]}}))}));
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let saved = Mutex::new(Vec::new());
        let result = run(
            &transport::client()?,
            &root,
            "secret",
            b"%PDF-1.7",
            1,
            None,
            |url| {
                saved.lock().unwrap().push(url.to_owned());
                Ok(())
            },
            Duration::ZERO,
            &|| Ok(()),
            &|_| Ok(()),
        )
        .await?;
        assert_eq!(
            saved.lock().unwrap().as_slice(),
            std::slice::from_ref(&operation)
        );
        assert_eq!(result.classification, "standalone_slip");
        run(
            &transport::client()?,
            &root,
            "secret",
            b"ignored",
            1,
            Some(&operation),
            |_| panic!("resume must not submit"),
            Duration::ZERO,
            &|| Ok(()),
            &|_| panic!("resume must not consume monthly pages"),
        )
        .await?;
        assert_eq!(submits.load(Ordering::SeqCst), 1);
        task.abort();
        Ok(())
    }
    #[test]
    fn poll_urls_cannot_leak_keys_to_another_host_or_path() -> Result<()> {
        let root = Settings::azure_url("https://test.cognitiveservices.azure.com")?;
        for url in ["https://evil.invalid/documentintelligence/documentModels/prebuilt-layout/analyzeResults/test","https://test.cognitiveservices.azure.com/unrelated","http://test.cognitiveservices.azure.com/documentintelligence/documentModels/prebuilt-layout/analyzeResults/test","https://user:pass@test.cognitiveservices.azure.com/documentintelligence/documentModels/prebuilt-layout/analyzeResults/test"] {assert!(operation_url(&root,url).is_err());}
        Ok(())
    }
}

#[cfg(test)]
mod expiry_tests {
    use super::*;
    use axum::{
        response::IntoResponse,
        routing::{get, post},
        Json, Router,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    };
    #[tokio::test]
    async fn expired_operation_clears_id_and_only_explicit_retry_submits() -> Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let root: reqwest::Url = format!("http://{}/", listener.local_addr()?).parse()?;
        let operation = format!(
            "{}{PATH}new?api-version=2024-11-30",
            root.as_str().trim_end_matches('/')
        );
        let posts = Arc::new(AtomicUsize::new(0));
        let counter = posts.clone();
        let op = operation.clone();
        let router=Router::new().route("/documentintelligence/documentModels/prebuilt-layout:analyze",post(move||{let counter=counter.clone();let op=op.clone();async move {counter.fetch_add(1,Ordering::SeqCst);(axum::http::StatusCode::ACCEPTED,[("Operation-Location",op)],"")}})).route("/documentintelligence/documentModels/prebuilt-layout/analyzeResults/{id}",get(|axum::extract::Path(id):axum::extract::Path<String>|async move {
            if id=="old" {axum::http::StatusCode::NOT_FOUND.into_response()}else{Json(json!({"status":"succeeded","analyzeResult":{"pages":[{"pageNumber":1,"lines":[{"content":"Zahlungsanweisung"}]}]}})).into_response()}
        }));
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let old = operation.replace("/new?", "/old?");
        let saved = Mutex::new(Vec::new());
        let persist = |url: &str| {
            saved.lock().unwrap().push(url.to_owned());
            Ok(())
        };
        let error = run(
            &transport::client()?,
            &root,
            "secret",
            b"%PDF",
            1,
            Some(&old),
            persist,
            Duration::ZERO,
            &|| Ok(()),
            &|_| Ok(()),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("potentially billable"));
        assert_eq!(posts.load(Ordering::SeqCst), 0);
        assert_eq!(saved.lock().unwrap().as_slice(), &[String::new()]);
        run(
            &transport::client()?,
            &root,
            "secret",
            b"%PDF",
            1,
            None,
            persist,
            Duration::ZERO,
            &|| Ok(()),
            &|_| Ok(()),
        )
        .await?;
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        task.abort();
        Ok(())
    }
}
