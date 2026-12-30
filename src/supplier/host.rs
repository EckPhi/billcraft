use super::{
    contract::Settlement,
    wasm::{Capability, ContentType, Exchange, HttpMethod, HttpRequest, MAX_OUTPUT},
};
use crate::secrets::Vault;
use crate::store::Store;
use anyhow::{bail, ensure, Context, Result};
use reqwest::{
    header::{HeaderName, HeaderValue, AUTHORIZATION, RETRY_AFTER},
    StatusCode, Url,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    net::IpAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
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
    bearer: Option<String>,
    api_key: Option<String>,
}

/// The exact endpoints that receive a provider's credential.
pub struct CredentialTarget<'a> {
    pub lookup: &'a str,
    pub reconcile: Option<&'a str>,
    api_key: bool,
}

impl CredentialTarget<'_> {
    pub fn header(&self, secret: &str) -> Result<HeaderValue> {
        ensure!(
            !secret.trim().is_empty() && secret.len() <= 4096,
            "Invalid supplier credential configuration"
        );
        let prefix = if self.api_key { "" } else { "Bearer " };
        let mut header = HeaderValue::from_str(&format!("{prefix}{secret}"))
            .map_err(|_| anyhow::anyhow!("Invalid supplier credential"))?;
        header.set_sensitive(true);
        Ok(header)
    }
}

/// Where a provider's credential goes, or `None` if it has none to configure.
pub fn credential_target(
    access: &Capability,
    required: bool,
) -> Result<Option<CredentialTarget<'_>>> {
    if !required {
        return Ok(None);
    }
    Ok(match access {
        Capability::Https { lookup, reconcile } => Some(CredentialTarget {
            lookup,
            reconcile: reconcile.as_deref(),
            api_key: false,
        }),
        Capability::HttpsEndpoints { endpoints } => match endpoints.as_slice() {
            [endpoint] => Some(CredentialTarget {
                lookup: &endpoint.url,
                reconcile: None,
                api_key: true,
            }),
            _ => bail!("A supplier API key requires one endpoint"),
        },
        _ => None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialSource {
    /// Saved in the settings of the organization.
    Saved,
    /// Granted by the host operator in the environment.
    Server,
}

// The organization saves a credential in the settings, or the host operator provisions one.
// Both are bound to exact endpoints. Organization activation separately authorizes disclosure
// to the package's declared endpoints.
pub fn credential(
    db: &Connection,
    vault: &Vault,
    org: &str,
    installed: &str,
    package: &str,
    target: &CredentialTarget<'_>,
) -> Result<(HeaderValue, CredentialSource)> {
    if let Some(secret) = super::storage::credential(db, vault, org, installed, target)? {
        return Ok((target.header(&secret)?, CredentialSource::Saved));
    }
    let raw = std::env::var("BILLCRAFT_SUPPLIER_HTTPS_GRANTS")
        .context("Supplier credential grant unavailable")?;
    Ok((
        select_grant(org, package, target, &raw)?,
        CredentialSource::Server,
    ))
}

fn select_grant(
    org: &str,
    package: &str,
    target: &CredentialTarget<'_>,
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
            && grant.lookup == target.lookup
            && grant.reconcile.as_deref() == target.reconcile
    });
    let grant = matching
        .next()
        .context("Supplier credential grant unavailable")?;
    ensure!(
        matching.next().is_none(),
        "Invalid supplier credential configuration"
    );
    let secret = match (target.api_key, grant.api_key, grant.bearer) {
        (true, Some(key), None) => key,
        (false, None, Some(token)) => token,
        _ => bail!("Invalid supplier credential configuration"),
    };
    target.header(&secret)
}

#[derive(Clone)]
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
    pub slow: bool,
    /// Set right before a request leaves BillCraft.
    pub submitted: Arc<AtomicBool>,
}

impl Call {
    pub fn exchange(self) -> Option<Exchange> {
        if matches!(self.access, Capability::Local {}) {
            return None;
        }
        let runtime = tokio::runtime::Handle::current();
        Some(Box::new(move |settlement, request| {
            self.dispatch(runtime, settlement, request)
        }))
    }

    /// Reconcile directly when the guest could not reach the status capability.
    /// Only a previously claimed reconciliation (with no lookup input) can use this path.
    pub async fn recover(self) -> Settlement {
        if self.input.is_some() {
            return Settlement::Unknown;
        }
        let runtime = tokio::runtime::Handle::current();
        super::wasm::run_blocking(self.deadline, self.slow, move || {
            let mut settlement = Settlement::Unknown;
            let _ = self.dispatch(runtime, &mut settlement, None);
            settlement
        })
        .await
        .unwrap_or(Settlement::Unknown)
    }

    fn check_deadline(&self) -> Result<()> {
        ensure!(
            Instant::now() < self.deadline,
            "Supplier host deadline elapsed"
        );
        Ok(())
    }

    fn authorized<T>(
        &self,
        mut action: impl FnMut(&Connection, Option<HeaderValue>) -> Result<T>,
    ) -> Result<T> {
        loop {
            self.check_deadline()?;
            let result = self.store.try_read(|state| {
                let Ok(db) = self.store.db.try_lock() else {
                    return Ok(None);
                };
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
                let credential = credential_target(&self.access, self.requires_credential)?
                    .map(|target| {
                        credential(
 &db, &state.secrets.vault, &self.org, &self.installed, &self.package, &target)
                    })
                    .transpose()?
                    .map(|(header, _)| header);
                self.check_deadline()?;
                action(&db, credential).map(Some)
            });
            if let Some(value) = result.transpose()?.flatten() {
                return Ok(value);
            }
            // This runs on a blocking worker, with neither lock held between attempts.
            std::thread::sleep(
                self.deadline
                    .saturating_duration_since(Instant::now())
                    .min(std::time::Duration::from_millis(2)),
            );
        }
    }

    fn dispatch(
        self,
        runtime: tokio::runtime::Handle,
        settlement: &mut Settlement,
        guest_request: Option<HttpRequest>,
    ) -> Result<Vec<u8>> {
        let reconciliation = self.input.is_none();
        ensure!(
            matches!(self.access, Capability::HttpsEndpoints { .. }) == guest_request.is_some(),
            "Invalid supplier host request"
        );
        match &self.access {
            Capability::Local {} => bail!("Supplier host capability is unavailable"),
            Capability::SyntheticReceipt {} => self.authorized(|db, _| {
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
            }),
            Capability::HttpsEndpoints { endpoints } => {
                ensure!(!reconciliation && self.charge.is_none(), "Invalid named supplier operation");
                let guest = guest_request.context("Missing supplier request")?;
                let target = endpoints.iter().find(|endpoint| endpoint.name == guest.name)
                    .context("Supplier endpoint was not approved")?;
                let url = endpoint(&target.url)?;
                let body = match target.method {
                    HttpMethod::Get => {
                        ensure!(guest.body.is_empty(), "Supplier GET cannot have a request body");
                        RequestBody::Get
                    }
                    HttpMethod::Post => RequestBody::Bytes(target.content_type, guest.body),
                };
                let timeout = self.deadline.saturating_duration_since(Instant::now());
                let (payload, confirmed) = runtime.block_on(async {
                    tokio::time::timeout(timeout, request(url, body, None, false, || {
                        self.authorized(|_, credential| {
                            self.submitted.store(true, Ordering::Release);
                            Ok(credential.map(|value| (HeaderName::from_static("x-api-key"), value)))
                        })
                    })).await?
                })?;
                *settlement = confirmed;
                Ok(payload)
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
                        request(url, RequestBody::Json(body), self.charge, reconciliation, || {
                            self.authorized(|_, credential| {
                                self.submitted.store(true, Ordering::Release);
                                if self.charge.is_some() {
                                    *settlement = Settlement::Unknown;
                                }
                                Ok(credential.map(|value| (AUTHORIZATION, value)))
                            })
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

#[cfg_attr(feature = "package-test", allow(dead_code))]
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

enum RequestBody {
    Get,
    Json(serde_json::Value),
    Bytes(ContentType, Vec<u8>),
}

#[derive(Debug)]
pub(super) struct Throttled {
    pub retry_after_seconds: u64,
}

impl std::fmt::Display for Throttled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Supplier endpoint throttled the lookup")
    }
}

impl std::error::Error for Throttled {}

fn retry_after(value: Option<&HeaderValue>, now: chrono::DateTime<chrono::Utc>) -> u64 {
    value
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            value.parse::<u64>().ok().or_else(|| {
                let deadline = chrono::DateTime::parse_from_rfc2822(value).ok()?;
                let remaining_ms = (deadline.to_utc() - now).num_milliseconds();
                Some(
                    u64::try_from(remaining_ms)
                        .unwrap_or_default()
                        .div_ceil(1000),
                )
            })
        })
        .unwrap_or(60)
        .clamp(1, 3600)
}

/// Connect only to public addresses, and pin them so a second DNS lookup cannot change them.
#[cfg(not(feature = "package-test"))]
async fn connect(url: Url) -> Result<(reqwest::Client, Url)> {
    let host = url.host_str().context("Missing supplier hostname")?;
    let mut addresses = Vec::<std::net::SocketAddr>::new();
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
    let client = client()
        .https_only(true)
        .resolve_to_addrs(host, &addresses)
        .build()?;
    Ok((client, url))
}

/// Connect only to local test services.
#[cfg(feature = "package-test")]
async fn connect(url: Url) -> Result<(reqwest::Client, Url)> {
    Ok((client().build()?, crate::test_endpoints::redirect(url)?))
}

fn client() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .retry(reqwest::retry::never())
}

async fn request(
    url: Url,
    body: RequestBody,
    reserved: Option<i64>,
    status: bool,
    authorize: impl FnOnce() -> Result<Option<(HeaderName, HeaderValue)>>,
) -> Result<(Vec<u8>, Settlement)> {
    let (client, url) = connect(url).await?;
    let named_endpoint = !matches!(&body, RequestBody::Json(_));
    let mut request = match body {
        RequestBody::Get => client.get(url),
        RequestBody::Json(body) => client.post(url).json(&body),
        RequestBody::Bytes(content_type, body) => client
            .post(url)
            .header(
                reqwest::header::CONTENT_TYPE,
                match content_type {
                    ContentType::Json => "application/json",
                    ContentType::Xml => "application/xml; charset=utf-8",
                    ContentType::SoapXml => "application/soap+xml; charset=utf-8",
                },
            )
            .body(body),
    };
    if let Some((name, value)) = authorize()? {
        request = request.header(name, value);
    }
    let mut response = request.send().await?;
    if named_endpoint && response.status() == StatusCode::TOO_MANY_REQUESTS {
        return Err(Throttled {
            retry_after_seconds: retry_after(
                response.headers().get(RETRY_AFTER),
                chrono::Utc::now(),
            ),
        }
        .into());
    }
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
    fn supplier_host_contention_and_expiry_prevent_submission() -> Result<()> {
        use crate::supplier::{contract, service, storage, synthetic::Adapter};
        use std::{sync::mpsc, time::Duration};

        let directory = tempfile::tempdir()?;
        let store = Arc::new(Store::open(directory.path())?);
        let org = store.org("").id;
        let entry = crate::plugin_store::save(
            &store,
            None,
            serde_json::json!({
                "id": "synthetic-company", "kind": "supplier-data-provider", "name": "Company",
                "version": "1.0.0", "schemaVersion": 1, "contractVersion": 1, "adapter": "synthetic-company"
            }),
        )?;
        let revision = service::revision(&entry).unwrap();
        let db = store.db.lock().unwrap();
        let tx = db.unchecked_transaction()?;
        let storage::Reservation::Ready(operation) = storage::reserve(
            &tx,
            &storage::Scope {
                org: &org,
                adapter: &entry.id,
            },
            "test",
            Adapter::Company.capabilities().policy.into(),
            &storage::Target::default(),
            Some(2),
            chrono::Utc::now(),
        )?
        else {
            panic!("expected charge reservation");
        };
        storage::set_operation_revision(&tx, &operation, &revision)?;
        storage::set_activation(
            &tx,
            &org,
            &entry.id,
            Some(&storage::Activation {
                fingerprint: revision.clone(),
                revision: "approved".into(),
                credential_scope: Some(entry.id.clone()),
                monthly_limit: Some(2),
                approval: Default::default(),
            }),
        )?;
        tx.commit()?;

        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        let handle = runtime.handle().clone();
        let call = Call {
            store: store.clone(),
            org,
            installed: entry.id.clone(),
            package: entry.id,
            package_revision: revision,
            activation_revision: Some("approved".into()),
            access: Capability::SyntheticReceipt {},
            requires_credential: true,
            operation,
            charge: Some(2),
            input: Some(serde_json::json!({})),
            deadline: Instant::now() + Duration::from_millis(200),
            slow: false,
            submitted: Default::default(),
        };
        let (send, receive) = mpsc::channel();
        let pending = call.clone();
        let worker = std::thread::spawn(move || {
            let mut settlement = contract::Settlement::Uncharged;
            send.send((pending.dispatch(handle, &mut settlement, None), settlement))
                .unwrap();
        });
        let result = receive.recv_timeout(Duration::from_secs(1));
        drop(db);
        worker.join().unwrap();
        let (result, settlement) =
            result.context("supplier dispatch waited on a contended lock")?;
        assert!(result.unwrap_err().to_string().contains("deadline elapsed"));
        assert_eq!(settlement, Settlement::Uncharged);

        let expired = Call {
            deadline: Instant::now(),
            ..call
        };
        let mut settlement = Settlement::Uncharged;
        assert!(expired
            .dispatch(runtime.handle().clone(), &mut settlement, None)
            .is_err());
        assert_eq!(settlement, Settlement::Uncharged);
        let receipts: i64 = store.db.lock().unwrap().query_row(
            "SELECT count(*) FROM synthetic_supplier_receipts",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(receipts, 0);
        Ok(())
    }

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
    fn bounds_supplier_retry_after_delta_and_http_date() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-23T12:00:00.500Z")
            .unwrap()
            .to_utc();
        let parse = |value| retry_after(Some(&HeaderValue::from_static(value)), now);
        assert_eq!(parse("20"), 20);
        assert_eq!(parse("Wed, 23 Dec 2026 12:00:03 GMT"), 3);
        assert_eq!(parse("9000"), 3600);
        assert_eq!(parse("0"), 1);
        assert_eq!(parse("invalid"), 60);
        assert_eq!(retry_after(None, now), 60);
    }

    #[test]
    fn named_api_key_is_scoped_and_never_used_as_a_bearer() {
        let url = "https://registry.example/soap";
        let grants = serde_json::json!([{
            "organization":"org", "package":"company", "lookup":url,
            "reconcile":null, "api_key":"test-key"
        }])
        .to_string();
        let target = |lookup, api_key| CredentialTarget {
            lookup,
            reconcile: None,
            api_key,
        };
        let credential = select_grant("org", "company", &target(url, true), &grants).unwrap();
        assert_eq!(credential, "test-key");
        assert!(credential.is_sensitive());
        assert!(select_grant("org", "company", &target(url, false), &grants).is_err());
        assert!(select_grant("other", "company", &target(url, true), &grants).is_err());
        assert!(select_grant(
            "org",
            "company",
            &target("https://registry.example/other", true),
            &grants
        )
        .is_err());
    }

    #[test]
    fn supplier_https_grants_bind_organization_package_and_exact_endpoints() {
        let lookup = "https://registry.example/search";
        let reconcile = "https://registry.example/status";
        let grant = serde_json::json!({"organization":"org", "package":"company",
            "lookup":lookup, "reconcile":reconcile, "bearer":"fixture-token"});
        let raw = serde_json::json!([grant]).to_string();
        let target = |lookup, reconcile| CredentialTarget {
            lookup,
            reconcile,
            api_key: false,
        };
        let granted = target(lookup, Some(reconcile));
        let header = select_grant("org", "company", &granted, &raw).unwrap();
        assert_eq!(header.to_str().unwrap(), "Bearer fixture-token");
        assert!(header.is_sensitive());
        for (org, id, url, status) in [
            ("other", "company", lookup, Some(reconcile)),
            ("org", "other", lookup, Some(reconcile)),
            ("org", "company", reconcile, Some(reconcile)),
            ("org", "company", lookup, None),
        ] {
            assert!(select_grant(org, id, &target(url, status), &raw).is_err());
        }
        let duplicate = serde_json::json!([grant, grant]).to_string();
        assert!(select_grant("org", "company", &granted, &duplicate).is_err());
    }
}
