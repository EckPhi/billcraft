//! Sends exporter, supplier and ERP requests to local test services, so unmodified packages with fixed
//! endpoints can be tested. Only builds with the `package-test` feature contain this module.
use anyhow::{ensure, Context, Result};
use reqwest::Url;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::LazyLock;

/// A JSON object that maps origins such as `https://api.example.com` to loopback HTTP origins.
const VARIABLE: &str = "BILLCRAFT_TEST_ENDPOINTS";

static ENDPOINTS: LazyLock<Result<Endpoints>> =
    LazyLock::new(|| Endpoints::parse(&std::env::var(VARIABLE).unwrap_or_else(|_| "{}".into())));

/// Reject an invalid configuration at startup instead of at the first request.
pub fn check() -> Result<()> {
    configured()?;
    eprintln!("Warning: this build is for testing packages. Exporters, suppliers and ERP adapters can only reach this computer.");
    Ok(())
}

/// The address to use for a request: the configured test service, or a loopback address as it is.
pub fn redirect(url: Url) -> Result<Url> {
    configured()?.redirect(url)
}

/// Mail servers are configured by address, so they need no mapping.
pub fn ensure_loopback(host: &str) -> Result<()> {
    ensure!(
        loopback(host),
        "This package test build only connects to loopback addresses or {VARIABLE}, not {host}"
    );
    Ok(())
}

fn configured() -> Result<&'static Endpoints> {
    ENDPOINTS
        .as_ref()
        .map_err(|error| anyhow::anyhow!("{error:#}"))
}

/// Names are not accepted, because they could resolve to another computer.
fn loopback(host: &str) -> bool {
    host.trim_matches(['[', ']'])
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

struct Endpoints(HashMap<String, Url>);

impl Endpoints {
    fn parse(text: &str) -> Result<Self> {
        let entries: HashMap<String, String> = serde_json::from_str(text)
            .with_context(|| format!("{VARIABLE} must be a JSON object of origins"))?;
        let mut endpoints = HashMap::new();
        for (from, to) in entries {
            let (source, target) = (origin(&from)?, origin(&to)?);
            ensure!(
                target.scheme() == "http" && target.host_str().is_some_and(loopback),
                "{VARIABLE} must map {from} to an HTTP loopback address, not {to}"
            );
            endpoints.insert(source.origin().ascii_serialization(), target);
        }
        Ok(Self(endpoints))
    }

    fn redirect(&self, mut url: Url) -> Result<Url> {
        let origin = url.origin().ascii_serialization();
        if let Some(target) = self.0.get(&origin) {
            let mut target = target.clone();
            target.set_path(url.path());
            target.set_query(url.query());
            url = target;
        } else {
            ensure_loopback(url.host_str().unwrap_or_default())?;
        }
        Ok(url)
    }
}

fn origin(value: &str) -> Result<Url> {
    let url = Url::parse(value).with_context(|| format!("Invalid origin {value} in {VARIABLE}"))?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none(),
        "{VARIABLE} takes origins without a path or credentials, not {value}"
    );
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redirect(url: &str) -> Result<String> {
        let map = r#"{"https://api.example.com":"http://127.0.0.1:8080","https://v6.example.com":"http://[::1]:8081"}"#;
        Ok(Endpoints::parse(map)?.redirect(url.parse()?)?.into())
    }

    #[test]
    fn a_mapped_address_keeps_its_path_and_query() -> Result<()> {
        for (from, to) in [
            (
                "https://api.example.com/v1/a%20b?x=1",
                "http://127.0.0.1:8080/v1/a%20b?x=1",
            ),
            ("https://api.example.com:443/", "http://127.0.0.1:8080/"),
            ("https://v6.example.com/v1", "http://[::1]:8081/v1"),
        ] {
            assert_eq!(redirect(from)?, to);
        }
        Ok(())
    }

    #[test]
    fn unmapped_addresses_must_be_loopback() {
        for url in ["http://127.0.0.1:9000/x", "http://[::1]:9000/x"] {
            assert_eq!(redirect(url).unwrap(), url);
        }
        for url in [
            "http://api.example.com/",
            "https://api.example.com:8443/",
            "https://api.example.com.test/",
            "http://localhost:9000/",
            "http://192.168.1.2/",
        ] {
            assert!(redirect(url).is_err(), "{url}");
        }
    }

    #[test]
    fn invalid_maps_are_rejected() {
        for map in [
            "",
            "[]",
            r#"{"api.example.com":"http://127.0.0.1:1"}"#,
            r#"{"https://api.example.com/v1":"http://127.0.0.1:1"}"#,
            r#"{"https://api.example.com":"http://127.0.0.1:1/v1"}"#,
            r#"{"https://api.example.com":"https://127.0.0.1:1"}"#,
            r#"{"https://api.example.com":"http://localhost:1"}"#,
            r#"{"https://api.example.com":"http://192.168.1.2:1"}"#,
        ] {
            assert!(Endpoints::parse(map).is_err(), "{map}");
        }
    }
}
