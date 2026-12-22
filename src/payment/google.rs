//! Google Enterprise Document OCR (OCR_PROCESSOR), using renewable service-account auth.
use super::{
    layout::{self, Line, Page},
    ocr::{OcrProvider, OcrRequest, Permit, Submit},
    transport, Analysis, Settings,
};
use anyhow::{ensure, Context, Result};
use base64::Engine;
use gcp_auth::TokenProvider;
use serde_json::{json, Value};
use std::time::Duration;

pub fn endpoint(settings: &Settings) -> String {
    let resource = format!(
        "https://{}-documentai.googleapis.com/v1/projects/{}/locations/{}/processors/{}",
        settings.region, settings.google_project, settings.region, settings.google_processor
    );
    if settings.google_version.is_empty() {
        format!("{resource}:process")
    } else {
        format!(
            "{resource}/processorVersions/{}:process",
            settings.google_version
        )
    }
}
pub fn credentials_json(raw: &str) -> Result<String> {
    ensure!(
        raw.len() <= 1 << 20,
        "Google credential reference is too large"
    );
    let contents = if raw.trim_start().starts_with('{') {
        raw.to_owned()
    } else {
        let metadata = std::fs::metadata(raw)
            .map_err(|_| anyhow::anyhow!("Google credential file unavailable"))?;
        ensure!(
            metadata.is_file() && metadata.len() <= 1 << 20,
            "Invalid Google credential file"
        );
        std::fs::read_to_string(raw)
            .map_err(|_| anyhow::anyhow!("Cannot read Google credentials"))?
    };
    let mut value: Value = serde_json::from_str(&contents)
        .map_err(|_| anyhow::anyhow!("Invalid Google service-account JSON"))?;
    ensure!(
        value["type"] == "service_account",
        "Use a Google service-account credential, not an expiring access token"
    );
    ensure!(
        value["client_email"]
            .as_str()
            .is_some_and(|s| s.ends_with(".iam.gserviceaccount.com"))
            && value["private_key"]
                .as_str()
                .is_some_and(|s| s.starts_with("-----BEGIN PRIVATE KEY-----")),
        "Incomplete Google service-account credentials"
    );
    // Never honor a credential document's arbitrary token endpoint.
    value["token_uri"] = json!("https://oauth2.googleapis.com/token");
    Ok(value.to_string())
}
pub(super) struct Google;

impl OcrProvider for Google {
    async fn extract(request: OcrRequest<'_>) -> Result<Analysis> {
        let OcrRequest {
            pdf,
            pages,
            settings,
            permit,
            submit,
            ..
        } = request;
        permit()?;
        let raw = settings
            .key()
            .context("Google service-account credentials are not configured")?;
        let json = tokio::task::spawn_blocking(move || credentials_json(&raw))
            .await
            .map_err(|_| anyhow::anyhow!("Cannot load Google credentials"))??;
        let account = gcp_auth::CustomServiceAccount::from_json(&json)
            .map_err(|_| anyhow::anyhow!("Invalid Google service-account private key"))?;
        permit()?;
        let token = tokio::time::timeout(
            Duration::from_secs(30),
            account.token(&["https://www.googleapis.com/auth/cloud-platform"]),
        )
        .await
        .map_err(|_| anyhow::anyhow!("Google authentication timed out"))?
        .map_err(|_| {
            anyhow::anyhow!("Google authentication failed; check service-account access")
        })?;
        permit()?;
        let client = transport::client()?;
        let resource = format!(
            "https://{}-documentai.googleapis.com/v1/projects/{}/locations/{}/processors/{}",
            settings.region, settings.google_project, settings.region, settings.google_processor
        );
        verify_processor(&client, &resource, token.as_str()).await?;
        send(
            &client,
            &endpoint(settings),
            token.as_str(),
            pdf,
            pages,
            settings.model(),
            permit,
            submit,
        )
        .await
    }
}

pub fn request(pdf: &[u8]) -> Value {
    json!({"rawDocument":{"content":base64::engine::general_purpose::STANDARD.encode(pdf),"mimeType":"application/pdf"},"skipHumanReview":true,"fieldMask":"text,pages.pageNumber,pages.dimension,pages.lines,pages.transforms,error"})
}
#[allow(clippy::too_many_arguments)]
async fn send(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    pdf: &[u8],
    pages: u32,
    model: String,
    permit: Permit<'_>,
    submit: Submit<'_>,
) -> Result<Analysis> {
    permit()?;
    submit(pages)?;
    let response = client
        .post(url)
        .bearer_auth(token)
        .json(&request(pdf))
        .send()
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "Google request outcome unknown; retry manually to avoid duplicate charges"
            )
        })?;
    let value = transport::json(response, "Google Document AI").await?;
    parse_response(&value, pages, model)
}
fn index(value: &Value) -> Option<usize> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
        .and_then(|n| usize::try_from(n).ok())
}
fn anchor(text: &str, offsets: &[usize], anchor: &Value) -> Result<String> {
    let segments = anchor["textSegments"]
        .as_array()
        .context("Missing Google text anchor")?;
    let mut result = String::new();
    for segment in segments {
        let start = segment
            .get("startIndex")
            .map(index)
            .unwrap_or(Some(0))
            .context("Invalid Google text start")?;
        let end = index(&segment["endIndex"]).context("Invalid Google text end")?;
        ensure!(start <= end, "Invalid Google text range");
        let start = *offsets
            .get(start)
            .context("Google text start outside document")?;
        let end = *offsets
            .get(end)
            .context("Google text end outside document")?;
        result.push_str(&text[start..end]);
    }
    Ok(result.trim_end().into())
}
pub fn parse_response(response: &Value, expected: u32, model: String) -> Result<Analysis> {
    let doc = &response["document"];
    ensure!(
        doc.get("error")
            .is_none_or(|error| error["code"].as_i64().unwrap_or(0) == 0),
        "Google document processing reported an error"
    );
    let text = doc["text"]
        .as_str()
        .context("Google response has no source text")?;
    let mut offsets: Vec<_> = text.char_indices().map(|(i, _)| i).collect();
    offsets.push(text.len());
    let pages = doc["pages"]
        .as_array()
        .context("Google response has no page evidence")?;
    ensure!(pages.len() <= 20, "Too many Google pages");
    let mut result = vec![];
    for page in pages {
        let number = page["pageNumber"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .context("Invalid Google page number")?;
        let mut lines = vec![];
        for line in page["lines"].as_array().into_iter().flatten() {
            let content = anchor(text, &offsets, &line["layout"]["textAnchor"])?;
            let poly = &line["layout"]["boundingPoly"];
            let normalized = poly["normalizedVertices"].as_array();
            let vertices = normalized.or_else(|| poly["vertices"].as_array());
            let points: Vec<_> = vertices
                .into_iter()
                .flatten()
                .map(|v| (v["x"].as_f64().unwrap_or(0.), v["y"].as_f64().unwrap_or(0.)))
                .collect();
            let (width, height) = if normalized.is_some() {
                (1., 1.)
            } else {
                (
                    page["dimension"]["width"].as_f64().unwrap_or(0.),
                    page["dimension"]["height"].as_f64().unwrap_or(0.),
                )
            };
            // Google geometry can refer to a deskewed/rotated image. Show the original
            // page without a precise highlight when transforms aren't mapped back.
            let region = if page["transforms"].as_array().is_some_and(|t| !t.is_empty()) {
                None
            } else {
                layout::bounds(&points, width, height)
            };
            lines.push(Line {
                text: content,
                region,
            });
        }
        result.push(Page { number, lines });
    }
    layout::analyze(result, expected, model)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::post, Json, Router};
    #[tokio::test]
    async fn sends_raw_document_and_never_reflects_remote_error_or_token() -> Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/process", listener.local_addr()?);
        let router = Router::new().route(
            "/process",
            post(
                |headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(headers["authorization"], "Bearer secret");
                    assert_eq!(body["rawDocument"]["mimeType"], "application/pdf");
                    assert!(body["fieldMask"].as_str().unwrap().contains("pages.lines"));
                    (
                        axum::http::StatusCode::FORBIDDEN,
                        "secret reflected by provider",
                    )
                },
            ),
        );
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let error = send(
            &transport::client()?,
            &url,
            "secret",
            b"%PDF-1.7",
            1,
            "fixture".into(),
            &|| Ok(()),
            &|_| Ok(()),
        )
        .await
        .unwrap_err();
        task.abort();
        assert!(error.to_string().contains("403"));
        assert!(!error.to_string().contains("secret"));
        Ok(())
    }
    #[test]
    fn service_account_cannot_redirect_credential_exchange() -> Result<()> {
        let input = json!({"type":"service_account","client_email":"example@project.iam.gserviceaccount.com","private_key":"-----BEGIN PRIVATE KEY-----\nfixture\n-----END PRIVATE KEY-----","token_uri":"https://evil.invalid"});
        let normalized: Value = serde_json::from_str(&credentials_json(&input.to_string())?)?;
        assert_eq!(
            normalized["token_uri"],
            "https://oauth2.googleapis.com/token"
        );
        assert!(credentials_json("not a credential").is_err());
        Ok(())
    }
    #[test]
    fn unicode_character_anchors_and_out_of_bounds_are_checked() -> Result<()> {
        let text = "ä\nBetrag: 12,30";
        let mut offsets: Vec<_> = text.char_indices().map(|(i, _)| i).collect();
        offsets.push(text.len());
        assert_eq!(
            anchor(
                text,
                &offsets,
                &json!({"textSegments":[{"startIndex":"2","endIndex":"15"}]})
            )?,
            "Betrag: 12,30"
        );
        assert!(anchor(
            text,
            &offsets,
            &json!({"textSegments":[{"endIndex":"999"}]})
        )
        .is_err());
        Ok(())
    }
}

async fn verify_processor(client: &reqwest::Client, url: &str, token: &str) -> Result<()> {
    let response = client
        .get(url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("Cannot verify Google processor type"))?;
    let value = transport::json(response, "Google processor metadata").await?;
    ensure!(value["type"]=="OCR_PROCESSOR","Select an Enterprise Document OCR (OCR_PROCESSOR); other processor types have different pricing and extraction behavior");
    Ok(())
}

#[cfg(test)]
mod guard_tests {
    use super::*;
    #[tokio::test]
    async fn disabled_before_send_never_posts_a_document() -> Result<()> {
        let error = send(
            &transport::client()?,
            "http://127.0.0.1:9/process",
            "secret",
            b"%PDF",
            1,
            "test".into(),
            &|| anyhow::bail!("disabled before upload"),
            &|_| panic!("must not reserve"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "disabled before upload");
        Ok(())
    }
    #[tokio::test]
    async fn paid_processor_type_is_rejected_before_document_upload() -> Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/processor", listener.local_addr()?);
        let router = axum::Router::new().route(
            "/processor",
            axum::routing::get(|| async { axum::Json(json!({"type":"INVOICE_PROCESSOR"})) }),
        );
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let error = verify_processor(&transport::client()?, &url, "secret")
            .await
            .unwrap_err();
        task.abort();
        assert!(error.to_string().contains("OCR_PROCESSOR"));
        Ok(())
    }
}
