//! Shared bounded HTTP utilities. Never reflect provider bodies or reqwest URLs into errors.
use anyhow::{ensure, Result};
use serde_json::Value;
use std::time::Duration;
pub type Submit<'a> = &'a (dyn Fn(u32) -> Result<()> + Sync);
pub type Permit<'a> = &'a (dyn Fn() -> Result<()> + Sync);

pub fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .timeout(Duration::from_secs(90))
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}
pub async fn json(mut response: reqwest::Response, provider: &str) -> Result<Value> {
    ensure!(
        response.status().is_success(),
        "{provider} returned HTTP {}; verify credentials, quota and configuration before retrying",
        response.status().as_u16()
    );
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("Incomplete {provider} response"))?
    {
        ensure!(
            data.len() + chunk.len() <= 8 << 20,
            "{provider} response exceeded 8 MiB"
        );
        data.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&data).map_err(|_| anyhow::anyhow!("Invalid {provider} JSON response"))
}

pub async fn extract(
    pdf: &[u8],
    pages: u32,
    settings: &super::Settings,
    resume: Option<&str>,
    persist: impl Fn(&str) -> Result<()>,
    permit: Permit<'_>,
    submit: Submit<'_>,
) -> Result<super::Analysis> {
    permit()?;
    settings.validate()?;
    settings.validate_document(pages, pdf.len())?;
    match settings.provider {
        super::Provider::Mistral => {
            permit()?;
            super::provider::extract(pdf, pages, settings, submit).await
        }
        super::Provider::Azure => {
            super::azure::extract(pdf, pages, settings, resume, persist, permit, submit).await
        }
        super::Provider::Google => {
            super::google::extract(pdf, pages, settings, permit, submit).await
        }
        super::Provider::Docling => {
            super::docling::extract(pdf, pages, settings, permit, submit).await
        }
    }
}
