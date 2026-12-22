use super::{
    contract::Settlement,
    wasm::{Capability, Exchange, MAX_OUTPUT},
};
use crate::store::Store;
use anyhow::{bail, ensure, Context, Result};
use reqwest::{header::HeaderValue, Url};
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Instant,
};

pub fn endpoint(value: &str) -> Result<Url> {
    let url = Url::parse(value).context("Invalid supplier HTTPS endpoint")?;
    ensure!(
        value.len() <= 512 && url.scheme() == "https"
            && url.host_str().is_some_and(|host| host.contains('.') && host.parse::<IpAddr>().is_err() && !host.contains(':'))
            && url.port_or_known_default() == Some(443)
            && url.username().is_empty() && url.password().is_none()
            && url.query().is_none() && url.fragment().is_none(),
        "Supplier endpoints must be HTTPS DNS names on port 443 without credentials, query, or fragment"
    );
    Ok(url)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    organization: String,
    package: String,
    lookup: String,
    reconcile: Option<String>,
    bearer: String,
}

// The host operator provisions credentials for exact endpoints. Organization
// activation separately authorizes disclosure to the package's declared endpoints.
pub fn credential(
    org: &str,
    package: &str,
    access: &Capability,
    required: bool,
) -> Result<Option<HeaderValue>> {
    let Capability::Https { lookup, reconcile } = access else {
        return Ok(None);
    };
    if !required {
        return Ok(None);
    }
    let raw = std::env::var("BILLCRAFT_SUPPLIER_HTTPS_GRANTS")
        .context("Supplier credential grant unavailable")?;
    select_grant(org, package, lookup, reconcile.as_deref(), &raw).map(Some)
}

fn select_grant(
    org: &str,
    package: &str,
    lookup: &str,
    reconcile: Option<&str>,
    raw: &str,
) -> Result<HeaderValue> {
    ensure!(
        raw.len() <= 64 * 1024,
        "Invalid supplier credential configuration"
    );
    let grants: Vec<Grant> = serde_json::from_str(raw)
        .map_err(|_| anyhow::anyhow!("Invalid supplier credential configuration"))?;
    let mut matching = grants.into_iter().filter(|grant| {
        grant.organization == org
            && grant.package == package
            && grant.lookup == lookup
            && grant.reconcile.as_deref() == reconcile
    });
    let grant = matching
        .next()
        .context("Supplier credential grant unavailable")?;
    ensure!(
        matching.next().is_none() && !grant.bearer.is_empty() && grant.bearer.len() <= 4096,
        "Invalid supplier credential configuration"
    );
    let mut header = HeaderValue::from_str(&format!("Bearer {}", grant.bearer))
        .map_err(|_| anyhow::anyhow!("Invalid supplier credential"))?;
    header.set_sensitive(true);
    Ok(header)
}

pub struct Call {
    pub store: Arc<Store>,
    pub org: String,
    pub installed: String,
    pub package: String,
    pub package_revision: String,
    pub activation_revision: Option<String>,
    pub access: Capability,
    pub requires_credential: bool,
    pub operation: String,
    pub charge: Option<i64>,
    pub input: Option<serde_json::Value>,
    pub deadline: Instant,
}

impl Call {
    pub fn exchange(self) -> Option<Exchange> {
        if matches!(self.access, Capability::Local) {
            return None;
        }
        let runtime = tokio::runtime::Handle::current();
        Some(Box::new(move |settlement| {
            self.dispatch(runtime, settlement)
        }))
    }

    fn authorized(&self) -> Result<Option<HeaderValue>> {
        self.store.read(|state| {
            ensure!(
                state.organizations.iter().any(|org| org.id == self.org),
                "Supplier organization unavailable"
            );
            let entry = state
                .plugins
                .iter()
                .find(|entry| entry.id == self.installed)
                .context("Supplier package unavailable")?;
            ensure!(
                super::service::revision(entry).as_deref() == Some(self.package_revision.as_str()),
                "Supplier package changed"
            );
            let db = self.store.db.lock().unwrap();
            let operation_state = if self.input.is_none() { "uncertain" } else { "in_flight" };
            let operation_exists: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM supplier_operations WHERE operation_key=?1 AND org_id=?2
                 AND adapter=?3 AND state=?4 AND (package_revision=?5 OR package_revision IS NULL))",
                params![self.operation, self.org, self.package, operation_state, self.package_revision],
                |row| row.get(0),
            )?;
            ensure!(operation_exists, "Supplier operation unavailable");
            if let Some(expected) = &self.activation_revision {
                let activation = super::storage::activation(&db, &self.org, &self.installed)?;
                ensure!(
                    activation.is_some_and(|active| active.revision == *expected
                        && active.fingerprint == self.package_revision),
                    "Supplier activation changed"
                );
            }
            credential(
                &self.org,
                &self.package,
                &self.access,
                self.requires_credential,
            )
        })
    }

    fn dispatch(
        self,
        runtime: tokio::runtime::Handle,
        settlement: &mut Settlement,
    ) -> Result<Vec<u8>> {
        let reconciliation = self.input.is_none();
        match &self.access {
            Capability::Local => bail!("Supplier host capability is unavailable"),
            Capability::SyntheticReceipt => {
                self.authorized()?;
                let db = self.store.db.lock().unwrap();
                let charge = self.charge.context("Missing synthetic charge")?;
                *settlement = if reconciliation {
                    db.query_row(
                        "SELECT charged FROM synthetic_supplier_receipts WHERE operation_key=?1",
                        [&self.operation],
                        |row| row.get::<_, i64>(0),
                    )
                    .optional()?
                    .map_or(Settlement::Uncharged, Settlement::Charged)
                } else {
                    let inserted = db.execute(
                        "INSERT INTO synthetic_supplier_receipts
                         SELECT ?1, ?2 WHERE EXISTS(SELECT 1 FROM supplier_operations
                         WHERE operation_key=?1 AND org_id=?3 AND state='in_flight' AND reserved=?2)",
                        params![self.operation, charge, self.org],
                    )?;
                    ensure!(inserted == 1, "Supplier charge reservation unavailable");
                    Settlement::Charged(charge)
                };
                Ok(b"{}".to_vec())
            }
            Capability::Https { lookup, reconcile } => {
                let address = if reconciliation {
                    reconcile
                        .as_deref()
                        .context("Missing reconciliation endpoint")?
                } else {
                    lookup
                };
                let url = endpoint(address)?;
                let body = if self.charge.is_some() {
                    let mut body = serde_json::json!({"operation_key": self.operation});
                    if let Some(query) = &self.input {
                        body["query"] = query.clone();
                    }
                    body
                } else {
                    self.input.clone().context("Missing supplier query")?
                };
                let timeout = self.deadline.saturating_duration_since(Instant::now());
                let (payload, confirmed) = runtime.block_on(async {
                    tokio::time::timeout(
                        timeout,
                        request(url, body, self.charge, reconciliation, || {
                            let credential = self.authorized()?;
                            if self.charge.is_some() {
                                *settlement = Settlement::Unknown;
                            }
                            Ok(credential)
                        }),
                    )
                    .await?
                })?;
                *settlement = confirmed;
                Ok(payload)
            }
        }
    }
}

fn public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(a == 0
                || a == 10
                || a == 127
                || a >= 224
                || (a == 100 && (64..=127).contains(&b))
                || (a == 169 && b == 254)
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && b == 168)
                || (a == 192 && b == 0 && (c <= 2))
                || (a == 192 && b == 88 && c == 99)
                || (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
                || (a == 203 && b == 0 && c == 113))
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            // Global unicast, excluding special-purpose and transition ranges.
            a & 0xe000 == 0x2000
                && a != 0x2002
                && a != 0x3fff
                && !(a == 0x2001 && (b < 0x0200 || b == 0x0db8))
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Receipt {
    Uncharged,
    Charged { minor: i64 },
    Pending,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PaidResponse {
    receipt: Receipt,
    evidence: Option<serde_json::Value>,
}

async fn request(
    url: Url,
    body: serde_json::Value,
    reserved: Option<i64>,
    status: bool,
    authorize: impl FnOnce() -> Result<Option<HeaderValue>>,
) -> Result<(Vec<u8>, Settlement)> {
    let host = url.host_str().context("Missing supplier hostname")?;
    let mut addresses = Vec::<SocketAddr>::new();
    for address in tokio::net::lookup_host((host, 443)).await?.take(17) {
        ensure!(
            public_address(address.ip()),
            "Supplier endpoint resolved to a restricted address"
        );
        addresses.push(address);
    }
    ensure!(
        !addresses.is_empty() && addresses.len() <= 16,
        "Invalid supplier DNS response"
    );
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .retry(reqwest::retry::never())
        .resolve_to_addrs(host, &addresses)
        .build()?;
    let mut request = client.post(url).json(&body);
    if let Some(header) = authorize()? {
        request = request.header(reqwest::header::AUTHORIZATION, header);
    }
    let mut response = request.send().await?;
    ensure!(
        response.status().is_success(),
        "Supplier HTTPS request failed"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= MAX_OUTPUT - bytes.len(),
            "Supplier HTTPS response exceeds limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    if let Some(reserved) = reserved {
        let paid: PaidResponse =
            serde_json::from_slice(&bytes).context("Invalid supplier charge receipt")?;
        let settlement = match paid.receipt {
            Receipt::Uncharged => Settlement::Uncharged,
            Receipt::Charged { minor } if (0..=reserved).contains(&minor) => {
                Settlement::Charged(minor)
            }
            Receipt::Charged { .. } | Receipt::Pending => Settlement::Unknown,
        };
        // Status requests disclose no evidence to the guest.
        let payload = if status {
            b"{}".to_vec()
        } else {
            serde_json::to_vec(&paid.evidence)?
        };
        Ok((payload, settlement))
    } else {
        Ok((bytes, Settlement::Uncharged))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supplier_https_restricts_destinations_and_dial_addresses() {
        assert!(endpoint("https://registry.example/lookup").is_ok());
        for url in [
            "http://registry.example/lookup",
            "https://registry.example:444/lookup",
            "https://127.0.0.1/lookup",
            "https://user:password@registry.example/lookup",
            "https://registry.example/lookup?token=value",
            "https://[::1]/lookup",
        ] {
            assert!(endpoint(url).is_err(), "{url}");
        }
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "100.64.1.1",
            "169.254.169.254",
            "172.20.1.1",
            "192.168.3.4",
            "198.18.1.2",
            "::1",
            "::ffff:8.8.8.8",
            "fe80::1",
            "fc00::1",
            "2002::1",
            "2001:db8::1",
        ] {
            assert!(!public_address(ip.parse().unwrap()), "{ip}");
        }
        assert!(public_address("8.8.8.8".parse().unwrap()));
        assert!(public_address("2606:4700:4700::1111".parse().unwrap()));
    }
}

#[cfg(test)]
mod grants_tests {
    use super::*;

    #[test]
    fn supplier_https_grants_bind_organization_package_and_exact_endpoints() {
        let lookup = "https://registry.example/search";
        let reconcile = "https://registry.example/status";
        let grant = serde_json::json!({"organization":"org", "package":"company",
            "lookup":lookup, "reconcile":reconcile, "bearer":"fixture-token"});
        let raw = serde_json::json!([grant]).to_string();
        let header = select_grant("org", "company", lookup, Some(reconcile), &raw).unwrap();
        assert_eq!(header.to_str().unwrap(), "Bearer fixture-token");
        assert!(header.is_sensitive());
        for (org, id, url, status) in [
            ("other", "company", lookup, Some(reconcile)),
            ("org", "other", lookup, Some(reconcile)),
            ("org", "company", reconcile, Some(reconcile)),
            ("org", "company", lookup, None),
        ] {
            assert!(select_grant(org, id, url, status, &raw).is_err());
        }
        let duplicate = serde_json::json!([grant, grant]).to_string();
        assert!(select_grant("org", "company", lookup, Some(reconcile), &duplicate).is_err());
    }
}
