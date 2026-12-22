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
