use anyhow::{bail, Context, Result};

pub fn instance_url(value: &str) -> Result<String> {
    let value = value.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(value).context("Enter a BillCraft instance URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        bail!("Enter an HTTP or HTTPS BillCraft address without credentials");
    }
    Ok(value.into())
}

#[cfg(any(feature = "desktop", test))]
pub fn internal_url(base: &str, target: &str) -> bool {
    let (Ok(base), Ok(target)) = (reqwest::Url::parse(base), reqwest::Url::parse(target)) else {
        return false;
    };
    let prefix = base.path().trim_end_matches('/');
    base.origin() == target.origin()
        && (target.path() == prefix || target.path().starts_with(&format!("{prefix}/")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_instance_addresses() {
        assert_eq!(
            instance_url(" https://example.com/billcraft/ ").unwrap(),
            "https://example.com/billcraft"
        );
        for url in [
            "file:///tmp/test",
            "javascript:alert(1)",
            "https://user:pass@example.com",
            "https://example.com?token=secret",
            "https://example.com/#test",
            "not a url",
        ] {
            assert!(instance_url(url).is_err(), "accepted {url}");
        }
    }

    #[test]
    fn navigation_stays_on_the_selected_instance() {
        assert!(internal_url(
            "https://example.com/billcraft",
            "https://example.com/billcraft/api/documents/1/pdf"
        ));
        assert!(!internal_url(
            "https://example.com/billcraft",
            "https://example.com/billcraft-other"
        ));
        assert!(!internal_url(
            "https://example.com",
            "https://example.com.evil.test/"
        ));
        assert!(!internal_url("https://example.com", "http://example.com/"));
        assert!(!internal_url(
            "https://example.com",
            "https://example.com:9000/"
        ));
    }
}
