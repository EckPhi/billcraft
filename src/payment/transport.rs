//! Shared bounded HTTP utilities. Never reflect provider bodies or reqwest URLs into errors.
use anyhow::{ensure, Result};
use serde_json::Value;
use std::time::Duration;

pub fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .timeout(Duration::from_secs(90))
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}
pub fn check_key(status: reqwest::StatusCode, provider: &str) -> Result<()> {
    ensure!(
        ![401, 403].contains(&status.as_u16()),
        "{provider} rejected the key or its permissions (HTTP {}). Check the key under Settings → Plugins",
        status.as_u16()
    );
    Ok(())
}
pub async fn json(mut response: reqwest::Response, provider: &str) -> Result<Value> {
    check_key(response.status(), provider)?;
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
