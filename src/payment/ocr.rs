//! Shared extraction contract for the bundled payment OCR adapters.
use super::{Analysis, Provider, Settings};
use anyhow::Result;
use std::future::Future;

pub(super) type Permit<'a> = &'a (dyn Fn() -> Result<()> + Sync);
pub(super) type Submit<'a> = &'a (dyn Fn(u32) -> Result<()> + Sync);

pub(super) struct OcrRequest<'a> {
    pub pdf: &'a [u8],
    pub pages: u32,
    pub settings: &'a Settings,
    pub resume: Option<&'a str>,
    pub persist: &'a (dyn Fn(&str) -> Result<()> + Sync),
    pub permit: Permit<'a>,
    pub submit: Submit<'a>,
}

pub(super) trait OcrProvider {
    /// Extract analysis from a validated request. Reserve pages just before a
    /// new upload. Resuming or polling an existing operation only checks permission.
    fn extract(request: OcrRequest<'_>) -> impl Future<Output = Result<Analysis>> + Send;
}

pub(super) async fn extract(request: OcrRequest<'_>) -> Result<Analysis> {
    (request.permit)()?;
    request.settings.validate()?;
    request
        .settings
        .validate_document(request.pages, request.pdf.len())?;
    match request.settings.provider {
        Provider::Mistral => super::provider::Mistral::extract(request).await,
        Provider::Azure => super::azure::Azure::extract(request).await,
        Provider::Google => super::google::Google::extract(request).await,
        Provider::Docling => super::docling::Docling::extract(request).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dispatch_rejects_provider_page_limits_before_extraction() -> Result<()> {
        let azure = Settings {
            enabled: true,
            provider: Provider::Azure,
            key_env: "BC_AZURE_OCR_PAGE_LIMIT_TEST".into(),
            azure_endpoint: "https://test.cognitiveservices.azure.com".into(),
            azure_tier: "f0".into(),
            ..Default::default()
        };
        let google = Settings {
            enabled: true,
            provider: Provider::Google,
            key_env: "BC_GOOGLE_OCR_PAGE_LIMIT_TEST".into(),
            region: "eu".into(),
            google_project: "test-project".into(),
            google_processor: "test-processor".into(),
            ..Default::default()
        };

        for (settings, pages, expected) in [
            (&azure, 3, "Azure F0 supports up to 2 pages"),
            (
                &google,
                16,
                "Google synchronous OCR supports up to 15 pages",
            ),
        ] {
            settings.validate()?;
            let error = extract(OcrRequest {
                pdf: b"%PDF-1.7",
                pages,
                settings,
                resume: None,
                persist: &|_| panic!("invalid requests must not persist operations"),
                permit: &|| Ok(()),
                submit: &|_| panic!("invalid requests must not reserve pages"),
            })
            .await
            .unwrap_err();
            assert!(error.to_string().starts_with(expected), "{error}");
        }
        Ok(())
    }
}
