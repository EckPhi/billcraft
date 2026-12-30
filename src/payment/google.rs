//! Signs in with a Google service account. Plugins only say that they need this. They see neither
//! the account nor the token.
use anyhow::{ensure, Context, Result};
use gcp_auth::TokenProvider;
use serde_json::{json, Value};
use std::time::Duration;

const TOKEN_ADDRESS: &str = "https://oauth2.googleapis.com/token";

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
    value["token_uri"] = json!(TOKEN_ADDRESS);
    Ok(value.to_string())
}

pub async fn token(raw: String) -> Result<String> {
    let json = tokio::task::spawn_blocking(move || credentials_json(&raw))
        .await
        .context("Cannot load Google credentials")??;
    #[cfg(feature = "package-test")]
    let json = {
        let mut json: Value = serde_json::from_str(&json)?;
        let address = crate::test_endpoints::redirect(TOKEN_ADDRESS.parse()?)?;
        json["token_uri"] = json!(address.as_str());
        json.to_string()
    };
    let account = gcp_auth::CustomServiceAccount::from_json(&json)
        .map_err(|_| anyhow::anyhow!("Invalid Google service-account private key"))?;
    let token = tokio::time::timeout(
        Duration::from_secs(30),
        account.token(&["https://www.googleapis.com/auth/cloud-platform"]),
    )
    .await
    .context("Google authentication timed out")?
    .map_err(|_| anyhow::anyhow!("Google authentication failed; check service-account access"))?;
    Ok(token.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
