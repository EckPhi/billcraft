use super::{
    contract::{self, Record, RecordKind, Settlement},
    contract_v2::{
        self, Capabilities, IdentifierFormat, LookupStatus, ProviderResult, SupplierQuery,
    },
};
use anyhow::{anyhow, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, LazyLock, Mutex,
};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use wasmtime::{
    Caller, Config, Engine, ExternType, Linker, Module, Store, StoreLimits, StoreLimitsBuilder,
    ValType,
};

pub const MAX_INPUT: usize = 16 * 1024;
pub const MAX_ENDPOINTS: usize = 8;
pub const MAX_OUTPUT: usize = 128 * 1024;
const MAX_MEMORY: usize = 16 * 1024 * 1024;
const FUEL: u64 = 10_000_000;
/// The longest deadline of version 1 packages. Longer ones count as slow.
pub const MAX_TIMEOUT_MS: u64 = 2_000;
/// Some national VAT services need close to 8 seconds.
pub const MAX_SLOW_TIMEOUT_MS: u64 = 15_000;
const MAX_REUSE_SECONDS: u64 = 24 * 60 * 60;
pub(crate) const TICK_MS: u64 = 5;
pub const DISCOVER: i32 = 0;
pub const LOOKUP: i32 = 1;
pub const RECONCILE: i32 = 2;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Capability {
    // Serde ignores deny_unknown_fields for unit variants of tagged enums.
    Local {},
    SyntheticReceipt {},
    HttpsEndpoints {
        endpoints: Vec<HttpsEndpoint>,
    },
    Https {
        lookup: String,
        reconcile: Option<String>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HttpsEndpoint {
    pub name: String,
    pub url: String,
    pub method: HttpMethod,
    pub content_type: ContentType,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Post,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub enum ContentType {
    #[serde(rename = "application/json")]
    Json,
    #[serde(rename = "application/xml")]
    Xml,
    #[serde(rename = "application/soap+xml")]
    SoapXml,
}

impl Capability {
    fn import(&self) -> Option<(&'static str, usize)> {
        match self {
            Self::Local {} => None,
            Self::HttpsEndpoints { .. } => Some(("https_request", 6)),
            _ => Some(("exchange", 2)),
        }
    }
}

/// The terms of the service a provider uses, which each organization accepts at activation.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Terms {
    pub url: String,
    /// Plain text. Never render it as markup.
    pub notice: String,
    /// The date the package author last checked the terms.
    pub checked_on: String,
}

impl Terms {
    fn validate(&self) -> Result<()> {
        // Browsers and Url::parse repair malformed links. Require the written host to be the one
        // that opens, so the link people review and accept is exact.
        let authority = self
            .url
            .strip_prefix("https://")
            .and_then(|rest| rest.split(['/', '?', '#']).next());
        let exact = reqwest::Url::parse(&self.url).is_ok_and(|url| {
            url.domain().is_some_and(|host| {
                let opened = match url.port() {
                    Some(port) => format!("{host}:{port}"),
                    None => host.to_owned(),
                };
                host.contains('.')
                    && authority.is_some_and(|written| written.eq_ignore_ascii_case(&opened))
            })
        });
        ensure!(
            exact
                && self.url.len() <= 2048
                && self.url.bytes().all(|b| b.is_ascii_graphic() && b != b'\\'),
            "The terms url must be an HTTPS link with a DNS name and no credentials"
        );
        ensure!(
            !self.notice.trim().is_empty()
                && self.notice.chars().count() <= 1000
                && !self.notice.chars().any(|c| {
                    (c.is_control() && c != '\n')
                        // Characters that can display text in a misleading order.
                        || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                }),
            "The terms notice must be plain text with 1 to 1000 characters"
        );
        ensure!(
            // Chrono also reads forms such as 2026-1-5 and +10000-12-20.
            self.checked_on.len() == 10
                && self
                    .checked_on
                    .bytes()
                    .enumerate()
                    .all(|(index, b)| match index {
                        4 | 7 => b == b'-',
                        _ => b.is_ascii_digit(),
                    })
                && chrono::NaiveDate::parse_from_str(&self.checked_on, "%Y-%m-%d").is_ok(),
            "The terms checkedOn date must look like 2026-12-20"
        );
        Ok(())
    }
}

#[derive(Clone)]
pub struct Package {
    pub contract_version: u64,
    pub capabilities: Capabilities,
    pub access: Capability,
    pub terms: Option<Terms>,
    pub digest: String,
    bytes: std::sync::Arc<Vec<u8>>,
}

impl Package {
    pub fn from_definition(def: &Value) -> Result<Self> {
        ensure!(
            def["id"].as_str().is_some_and(label),
            "Invalid supplier package ID"
        );
        let contract_version = def["contractVersion"]
            .as_u64()
            .filter(|version| supported_contract(*version))
            .context("Unsupported supplier lookup contract version")?;
        ensure!(
            def["wasmAbiVersion"].as_u64() == Some(1),
            "Unsupported supplier Wasm ABI version"
        );
        let caps = capabilities(contract_version, def["capabilities"].clone())
            .context("Invalid supplier capabilities")?;
        let access: Capability = serde_json::from_value(def["hostCapability"].clone())
            .context("Invalid supplier host capability")?;
        let policy = &caps.policy;
        ensure!(
            (10..=if contract_version == contract::CONTRACT_VERSION {
                MAX_TIMEOUT_MS
            } else {
                MAX_SLOW_TIMEOUT_MS
            })
                .contains(&policy.timeout_ms)
                && (1..=600).contains(&policy.requests_per_minute)
                && policy
                    .server_requests_per_minute
                    .is_none_or(|limit| (1..=600).contains(&limit)),
            "Invalid supplier timeout or quota"
        );
        ensure!(
            policy.repeat_limit.is_none_or(|limit| {
                (1..=100).contains(&limit.lookups)
                    && (60..=MAX_REUSE_SECONDS as i64).contains(&limit.seconds)
            }) && policy
                .reuse_seconds
                .is_none_or(|seconds| (1..=MAX_REUSE_SECONDS).contains(&seconds)),
            "Invalid supplier repeat limit or reuse period"
        );
        ensure!(
            jurisdictions(&caps.jurisdictions)
                && caps.identifiers.len() <= 16
                && (!caps.identifiers.is_empty()
                    || caps.name_and_locality
                    || caps.company_search.is_some()),
            "Invalid supplier query capabilities"
        );
        if let Some(search) = &caps.company_search {
            ensure!(
                !search.save.is_empty()
                    && search.save.iter().enumerate().all(|(index, field)| {
                        matches!(
                            field,
                            contract::Field::LegalName | contract::Field::RegisteredOffice
                        ) && !search.save[..index].contains(field)
                    }),
                "A company search can save the legal name and the registered office"
            );
        }
        for (index, item) in caps.identifiers.iter().enumerate() {
            ensure!(
                label(&item.namespace)
                    && !caps.identifiers[..index]
                        .iter()
                        .any(|other| other.namespace == item.namespace),
                "Invalid or duplicate supplier identifier namespace"
            );
        }
        ensure!(
            (caps.match_fields.is_empty() && !caps.requester_vat)
                || caps
                    .identifiers
                    .iter()
                    .any(|item| item.format == IdentifierFormat::Vat),
            "Match fields and the requester VAT number require a VAT identifier"
        );
        for (index, item) in caps.match_fields.iter().enumerate() {
            ensure!(
                jurisdictions(&item.jurisdictions)
                    && item
                        .jurisdictions
                        .iter()
                        .all(|code| caps.jurisdictions.contains(code))
                    && !caps.match_fields[..index]
                        .iter()
                        .any(|other| other.field == item.field),
                "Invalid or duplicate supplier match field"
            );
        }
        if let Some(charge) = &policy.charge {
            ensure!(
                charge.currency.len() == 3
                    && charge.currency.bytes().all(|b| b.is_ascii_uppercase())
                    && (1..=1_000_000).contains(&charge.maximum_minor),
                "Invalid supplier charge policy"
            );
        }
        match &access {
            Capability::Local {} => ensure!(
                !policy.requires_credential && policy.charge.is_none(),
                "Local Wasm providers cannot request credentials or charges"
            ),
            Capability::SyntheticReceipt {} => ensure!(
                def["id"] == "synthetic-company"
                    && policy.requires_credential
                    && policy
                        .charge
                        .as_ref()
                        .is_some_and(|c| c.currency == "EUR" && c.maximum_minor == 2),
                "Synthetic receipts are reserved for the synthetic company provider"
            ),
            Capability::HttpsEndpoints { endpoints } => {
                ensure!(
                    policy.charge.is_none()
                        && (!policy.requires_credential
                            || matches!(endpoints.as_slice(), [HttpsEndpoint { method: HttpMethod::Post, .. }])),
                    "Named endpoints support free requests and require one POST endpoint for an API key"
                );
                ensure!(
                    (1..=MAX_ENDPOINTS).contains(&endpoints.len()),
                    "Invalid supplier endpoint count"
                );
                for (index, endpoint) in endpoints.iter().enumerate() {
                    super::host::endpoint(&endpoint.url)?;
                    ensure!(
                        label(&endpoint.name)
                            && !endpoints[..index]
                                .iter()
                                .any(|other| other.name == endpoint.name),
                        "Invalid or duplicate supplier endpoint name"
                    );
                }
            }
            Capability::Https { lookup, reconcile } => {
                let lookup = super::host::endpoint(lookup)?;
                ensure!(
                    policy.charge.is_some() == reconcile.is_some()
                        && (policy.charge.is_none() || policy.requires_credential),
                    "Invalid HTTPS charge policy"
                );
                if let Some(status) = reconcile {
                    let status = super::host::endpoint(status)?;
                    ensure!(
                        lookup.origin() == status.origin() && lookup != status,
                        "Charge status requires a distinct endpoint at the lookup origin"
                    );
                }
            }
        }
        let terms = def
            .get("terms")
            .map(|value| {
                // Serde also reads a struct from an array of its values.
                ensure!(value.is_object(), "Supplier terms must be a JSON object");
                let terms: Terms =
                    serde_json::from_value(value.clone()).context("Invalid supplier terms")?;
                terms.validate()?;
                Ok::<_, anyhow::Error>(terms)
            })
            .transpose()?;
        let digest = crate::plugin_store::wasm_archive::manifest_digest(def)?.to_owned();
        Ok(Self {
            contract_version,
            capabilities: caps,
            access,
            terms,
            digest,
            bytes: Default::default(),
        })
    }

    pub fn bind_module(mut self, bytes: impl Into<std::sync::Arc<Vec<u8>>>) -> Self {
        self.bytes = bytes.into();
        self
    }

    pub fn module(&self, definition: &Value) -> Result<Module> {
        use crate::plugin_store::wasm_archive::{manifest_digest, verify_module};
        ensure!(
            manifest_digest(definition)? == self.digest,
            "Supplier module does not match the manifest"
        );
        verify_module(&self.bytes, &self.digest)?;
        if let Some(module) = self.cached_module() {
            return Ok(module);
        }
        let module = Module::new(engine()?, self.bytes.as_slice())
            .context("Invalid supplier Wasm module")?;
        let mut cache = MODULES.lock().unwrap();
        if !cache.iter().any(|(digest, _)| digest == &self.digest) {
            if cache.len() == 16 {
                cache.pop_front();
            }
            cache.push_back((self.digest.clone(), module.clone()));
        }
        Ok(module)
    }

    pub fn cached_module(&self) -> Option<Module> {
        let mut cache = MODULES.lock().unwrap();
        let index = cache
            .iter()
            .position(|(digest, _)| digest == &self.digest)?;
        let item = cache.remove(index).unwrap();
        let module = item.1.clone();
        cache.push_back(item);
        Some(module)
    }

    pub fn validate(&self, definition: &Value) -> Result<()> {
        let module = self.module(definition)?;
        let mut imports = module.imports();
        let declared = match (self.access.import(), imports.next()) {
            (None, None) => true,
            (Some((name, params)), Some(import)) => {
                import.module() == "billcraft_supplier_v1"
                    && import.name() == name
                    && signature(import.ty(), params, ValType::I32)
            }
            _ => false,
        };
        ensure!(
            declared && imports.next().is_none(),
            "Unsupported or undeclared supplier Wasm import"
        );
        ensure!(
            module
                .get_export("alloc")
                .is_some_and(|ty| signature(ty, 1, ValType::I32))
                && module
                    .get_export("invoke")
                    .is_some_and(|ty| signature(ty, 3, ValType::I64))
                && matches!(module.get_export("memory"), Some(ExternType::Memory(mem)) if !mem.is_64() && !mem.is_shared()),
            "Supplier Wasm module is missing required exports"
        );
        let output = invoke(
            &module,
            DISCOVER,
            b"{}",
            None,
            Instant::now() + Duration::from_secs(2),
        )
        .output?;
        let discovered = serde_json::from_slice(&output)
            .map_err(anyhow::Error::from)
            .and_then(|value| capabilities(self.contract_version, value))
            .context("Invalid Wasm discovery result")?;
        ensure!(
            discovered == self.capabilities,
            "Wasm discovery differs from the supplier manifest"
        );
        Ok(())
    }
}

impl contract_v2::Policy {
    pub fn is_slow(&self) -> bool {
        self.timeout_ms > MAX_TIMEOUT_MS
    }
}

pub fn supported_contract(version: u64) -> bool {
    (contract::CONTRACT_VERSION..=contract_v2::CONTRACT_VERSION).contains(&version)
}

fn capabilities(contract_version: u64, value: Value) -> Result<Capabilities> {
    Ok(if contract_version == contract::CONTRACT_VERSION {
        serde_json::from_value::<contract::Capabilities>(value)?.into()
    } else {
        serde_json::from_value(value)?
    })
}

fn jurisdictions(codes: &[String]) -> bool {
    (1..=64).contains(&codes.len())
        && codes.iter().enumerate().all(|(index, code)| {
            code.len() == 2
                && code.bytes().all(|b| b.is_ascii_uppercase())
                && !codes[..index].contains(code)
        })
}

fn label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn signature(ty: ExternType, params: usize, result: ValType) -> bool {
    matches!(ty, ExternType::Func(f) if f.params().len() == params && f.params().all(|ty| matches!(ty, ValType::I32))
        && f.results().len() == 1 && f.results().all(|ty| ValType::eq(&ty, &result)))
}

static ENGINE: LazyLock<Result<Engine>> = LazyLock::new(|| {
    let mut config = Config::new();
    // Bundled packages can initialize Wasmtime before the host spawns PDF or browser tools.
    #[cfg(target_os = "macos")]
    config.macos_use_mach_ports(false);
    config
        .consume_fuel(true)
        .epoch_interruption(true)
        .wasm_memory64(false)
        .wasm_multi_memory(false)
        .max_wasm_stack(512 * 1024);
    let engine = Engine::new(&config)?;
    let ticker = engine.clone();
    std::thread::Builder::new()
        .name("supplier-wasm-clock".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_millis(TICK_MS));
            ticker.increment_epoch();
        })?;
    Ok(engine)
});
static MODULES: Mutex<VecDeque<(String, Module)>> = Mutex::new(VecDeque::new());
static INVOCATIONS: Semaphore = Semaphore::const_new(4);
/// Slow providers share fewer workers, so they cannot hold up the others.
static SLOW_INVOCATIONS: Semaphore = Semaphore::const_new(2);
pub static VALIDATIONS: Semaphore = Semaphore::const_new(2);

pub(crate) fn engine() -> Result<&'static Engine> {
    ENGINE
        .as_ref()
        .map_err(|error| anyhow!("Supplier runtime unavailable: {error:#}"))
}

pub struct HttpRequest {
    pub name: String,
    pub body: Vec<u8>,
}

pub type Exchange = Box<dyn FnOnce(&mut Settlement, Option<HttpRequest>) -> Result<Vec<u8>> + Send>;
struct Invocation {
    limits: StoreLimits,
    exchange: Option<Exchange>,
    called: bool,
    settlement: Settlement,
}

pub struct Outcome {
    pub output: Result<Vec<u8>>,
    pub called: bool,
    pub settlement: Settlement,
}

fn invoke(
    module: &Module,
    operation: i32,
    input: &[u8],
    exchange: Option<Exchange>,
    deadline: Instant,
) -> Outcome {
    let state = Invocation {
        limits: StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY)
            .table_elements(4096)
            .instances(1)
            .memories(1)
            .tables(1)
            .trap_on_grow_failure(true)
            .build(),
        exchange: None,
        called: false,
        settlement: if operation == RECONCILE {
            Settlement::Unknown
        } else {
            Settlement::Uncharged
        },
    };
    let mut store = Store::new(module.engine(), state);
    let output = (|| {
        ensure!(
            input.len() <= MAX_INPUT,
            "Supplier Wasm input exceeds limit"
        );
        ensure!(Instant::now() < deadline, "Supplier Wasm deadline elapsed");
        let mut linker = Linker::new(module.engine());
        linker.func_wrap(
            "billcraft_supplier_v1",
            "exchange",
            move |caller: Caller<'_, Invocation>, ptr: u32, capacity: u32| {
                exchange_bytes(caller, ptr, capacity, None, deadline)
            },
        )?;
        linker.func_wrap(
            "billcraft_supplier_v1",
            "https_request",
            move |mut caller: Caller<'_, Invocation>,
                  name: u32,
                  name_len: u32,
                  body: u32,
                  body_len: u32,
                  output: u32,
                  capacity: u32|
                  -> Result<i32> {
                ensure!(
                    name_len <= 64 && body_len as usize <= MAX_INPUT,
                    "Supplier request exceeds limits"
                );
                let memory = caller
                    .get_export("memory")
                    .and_then(|export| export.into_memory())
                    .context("Missing guest memory")?;
                let data = memory.data(&caller);
                let name = std::str::from_utf8(guest_bytes(data, name, name_len)?)?;
                ensure!(label(name), "Invalid supplier endpoint name");
                let request = HttpRequest {
                    name: name.to_owned(),
                    body: guest_bytes(data, body, body_len)?.to_vec(),
                };
                exchange_bytes(caller, output, capacity, Some(request), deadline)
            },
        )?;
        // Instantiate and call with the same fuel, memory and deadline.
        store.limiter(|s| &mut s.limits);
        store.set_fuel(FUEL)?;
        store.set_epoch_deadline(
            (deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u64)
                .div_ceil(TICK_MS)
                .max(1),
        );
        let instance = linker.instantiate(&mut store, module)?;
        let alloc = instance.get_typed_func::<u32, u32>(&mut store, "alloc")?;
        let invoke = instance.get_typed_func::<(i32, u32, u32), u64>(&mut store, "invoke")?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .context("Missing guest memory")?;
        let ptr = alloc.call(&mut store, input.len() as u32)?;
        memory.write(&mut store, ptr as usize, input)?;
        store.data_mut().exchange = exchange;
        let result = invoke.call(&mut store, (operation, ptr, input.len() as u32))?;
        ensure!(Instant::now() <= deadline, "Supplier Wasm deadline elapsed");
        let offset = (result >> 32) as usize;
        let len = (result as u32) as usize;
        ensure!(len <= MAX_OUTPUT, "Supplier Wasm output exceeds limit");
        let end = offset
            .checked_add(len)
            .context("Invalid supplier output length")?;
        Ok(memory
            .data(&store)
            .get(offset..end)
            .context("Invalid supplier output buffer")?
            .to_vec())
    })();
    let state = store.into_data();
    Outcome {
        output,
        called: state.called,
        settlement: state.settlement,
    }
}

fn guest_bytes(data: &[u8], ptr: u32, len: u32) -> Result<&[u8]> {
    let start = ptr as usize;
    let end = start
        .checked_add(len as usize)
        .context("Invalid supplier guest buffer")?;
    data.get(start..end)
        .context("Invalid supplier guest buffer")
}

fn exchange_bytes(
    mut caller: Caller<'_, Invocation>,
    ptr: u32,
    capacity: u32,
    request: Option<HttpRequest>,
    deadline: Instant,
) -> Result<i32> {
    ensure!(
        capacity as usize <= MAX_OUTPUT && Instant::now() < deadline,
        "Supplier host call exceeds limits"
    );
    let memory = caller
        .get_export("memory")
        .and_then(|export| export.into_memory())
        .context("Missing guest memory")?;
    guest_bytes(memory.data(&caller), ptr, capacity)?;
    let call = caller
        .data_mut()
        .exchange
        .take()
        .context("Supplier host capability is unavailable or already used")?;
    caller.data_mut().called = true;
    let payload = call(&mut caller.data_mut().settlement, request)?;
    ensure!(
        payload.len() <= capacity as usize,
        "Supplier host output exceeds guest buffer"
    );
    memory.write(&mut caller, ptr as usize, &payload)?;
    Ok(payload.len() as i32)
}

pub async fn run_blocking<T: Send + 'static>(
    deadline: Instant,
    slow: bool,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    let permits = tokio::time::timeout_at(deadline.into(), async {
        let slow = if slow {
            Some(SLOW_INVOCATIONS.acquire().await?)
        } else {
            None
        };
        Ok::<_, anyhow::Error>((slow, INVOCATIONS.acquire().await?))
    })
    .await??;
    // If the blocking pool is busy, cancel work that has yet to start. Once
    // running, keep its settlement result even when a submitted request times out.
    let claimed = Arc::new(AtomicBool::new(false));
    let worker_claim = Arc::clone(&claimed);
    let mut worker = tokio::task::spawn_blocking(move || {
        let _permits = permits;
        ensure!(
            !worker_claim.swap(true, Ordering::AcqRel) && Instant::now() < deadline,
            "Supplier invocation deadline elapsed before starting"
        );
        Ok(work())
    });
    match tokio::time::timeout_at(deadline.into(), &mut worker).await {
        Ok(result) => result?,
        Err(error) if !claimed.swap(true, Ordering::AcqRel) => {
            worker.abort();
            Err(error.into())
        }
        Err(_) => worker.await?,
    }
}

pub async fn run(
    module: Module,
    operation: i32,
    input: Vec<u8>,
    exchange: Option<Exchange>,
    deadline: Instant,
    slow: bool,
) -> Outcome {
    run_blocking(deadline, slow, move || {
        invoke(&module, operation, &input, exchange, deadline)
    })
    .await
    .unwrap_or_else(|error| Outcome {
        output: Err(error),
        called: false,
        settlement: Settlement::Unknown,
    })
}

pub fn evidence(
    output: &[u8],
    contract_version: u64,
    query: &SupplierQuery,
    retrieved_at: chrono::DateTime<chrono::Utc>,
) -> Result<ProviderResult> {
    let first_version = contract_version == contract::CONTRACT_VERSION;
    let mut result = if first_version {
        serde_json::from_slice::<contract::ProviderResult>(output).map(Into::into)
    } else {
        serde_json::from_slice::<ProviderResult>(output)
    }
    .context("Invalid supplier evidence")?;
    let valid_record = |record: &Record| {
        record.jurisdiction == query.jurisdiction()
            && label(&record.namespace)
            && !record.id.is_empty()
            && record.id.len() <= 300
            && !record.source.is_empty()
            && record.source.len() <= 300
    };
    let count = result.candidates.len();
    ensure!(
        count <= 32
            && match result.status {
                LookupStatus::Candidates => count == 1 && result.vat.is_none(),
                LookupStatus::Ambiguous => count > 1 && result.vat.is_none(),
                LookupStatus::Checked => count == 0 && result.vat.is_some(),
                _ => count == 0 && result.vat.is_none(),
            }
            && (!result.more || result.status == LookupStatus::Ambiguous),
        "Inconsistent supplier result"
    );
    for candidate in &mut result.candidates {
        ensure!(valid_record(&candidate.record), "Invalid supplier record");
        ensure!(
            candidate.registered_holder.as_ref().is_none_or(|holder| {
                candidate.record.kind == RecordKind::TradeRegistration
                    && valid_record(holder)
                    && holder.kind == RecordKind::LegalEntity
            }),
            "Invalid supplier registered holder reference"
        );
    }
    if let Some(vat) = &mut result.vat {
        ensure!(
            valid_record(&vat.registration)
                && vat.registration.kind == RecordKind::VatRegistration
                && vat
                    .request_reference
                    .as_ref()
                    .is_none_or(|value| value.len() <= 300),
            "Invalid VAT evidence"
        );
        ensure!(
            first_version
                || matches!(query, SupplierQuery::Identifier { namespace, value, .. }
                    if vat.registration.namespace == *namespace && vat.registration.id == *value),
            "The VAT evidence describes another number"
        );
        ensure!(
            vat.matches.iter().enumerate().all(|(index, item)| {
                query
                    .match_fields()
                    .iter()
                    .any(|input| input.field == item.field)
                    && !vat.matches[..index]
                        .iter()
                        .any(|other| other.field == item.field)
            }),
            "Supplier match results require a submitted field"
        );
        if !first_version {
            vat.request_reference = vat
                .request_reference
                .take()
                .filter(|value| query.requester_vat().is_some() && !value.trim().is_empty());
        }
        vat.checked_at = retrieved_at;
    }
    for observations in result
        .candidates
        .iter_mut()
        .map(|candidate| &mut candidate.observations)
        .chain(
            result
                .vat
                .iter_mut()
                .map(|vat| &mut vat.respondent_observations),
        )
    {
        ensure!(observations.len() <= 32, "Too many supplier observations");
        for observation in observations {
            ensure!(
                valid_record(&observation.provenance)
                    && observation.value.len() <= 1024
                    && observation
                        .effective_from
                        .zip(observation.effective_to)
                        .is_none_or(|(from, to)| from <= to),
                "Invalid supplier field evidence"
            );
            observation.retrieved_at = retrieved_at;
        }
    }
    result.retry_after_seconds = result.retry_after_seconds.map(|seconds| seconds.min(3600));
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    fn module(body: &str, imports: &str) -> Module {
        let wat = format!(
            r#"(module {imports}
            (memory (export "memory") 1)
            (data (i32.const 16) "ok")
            (func (export "alloc") (param i32) (result i32) i32.const 0)
            (func (export "invoke") (param i32 i32 i32) (result i64) {body})
        )"#
        );
        Module::new(engine().unwrap(), wat::parse_str(wat).unwrap()).unwrap()
    }

    fn call(module: &Module, exchange: Option<Exchange>) -> Outcome {
        invoke(
            module,
            LOOKUP,
            b"{}",
            exchange,
            Instant::now() + Duration::from_secs(2),
        )
    }

    #[test]
    fn wasm_checks_io_and_stops_excess_cpu_and_memory() {
        let valid = module("i64.const 68719476738", "");
        assert_eq!(call(&valid, None).output.unwrap(), b"ok");
        assert!(invoke(
            &valid,
            LOOKUP,
            &vec![0; MAX_INPUT + 1],
            None,
            Instant::now() + Duration::from_secs(1)
        )
        .output
        .is_err());
        for body in [
            "i64.const 131073",
            "i64.const -4294967294",
            "i32.const 256 memory.grow drop i64.const 0",
            "loop $loop br $loop end i64.const 0",
        ] {
            assert!(call(&module(body, ""), None).output.is_err(), "{body}");
        }
        let expired = invoke(&valid, LOOKUP, b"{}", None, Instant::now());
        assert!(expired.output.unwrap_err().to_string().contains("deadline"));
    }

    #[test]
    fn supplier_invocation_deadline_cancels_queued_blocking_work() -> Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .max_blocking_threads(1)
            .build()?;
        runtime.block_on(async {
            let (release, blocked) = std::sync::mpsc::channel();
            let worker = tokio::task::spawn_blocking(move || blocked.recv());
            let calls = Arc::new(AtomicUsize::new(0));
            let started = Arc::clone(&calls);
            let deadline = Instant::now() + Duration::from_millis(20);
            let result = tokio::time::timeout(
                Duration::from_secs(1),
                run_blocking(deadline, false, move || {
                    started.fetch_add(1, Ordering::Relaxed)
                }),
            )
            .await;
            release.send(())?;
            worker.await??;
            assert!(result
                .context("invocation waited for the blocking worker")?
                .is_err());
            // Let the blocking pool drain before confirming that it skipped the expired job.
            tokio::task::spawn_blocking(|| ()).await?;
            assert_eq!(calls.load(Ordering::Relaxed), 0);
            Ok(())
        })
    }

    #[test]
    fn wasm_host_call_requires_grant_and_is_consumed_once() {
        let import = r#"(import "billcraft_supplier_v1" "exchange" (func $call (param i32 i32) (result i32)))"#;
        let requests = "i32.const 16 i32.const 2 call $call drop";
        let guest = module(&format!("{requests} {requests} i64.const 0"), import);
        assert!(call(&guest, None).output.is_err());
        let counter = Arc::new(AtomicUsize::new(0));
        let invoked = Arc::clone(&counter);
        let outcome = call(
            &guest,
            Some(Box::new(move |settlement, _| {
                invoked.fetch_add(1, Ordering::Relaxed);
                *settlement = Settlement::Uncharged;
                Ok(b"{}".to_vec())
            })),
        );
        assert!(outcome.output.is_err());
        assert_eq!(counter.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn wasm_named_https_passes_only_the_endpoint_name_and_bounded_body() {
        let import = r#"(import "billcraft_supplier_v1" "https_request" (func $request (param i32 i32 i32 i32 i32 i32) (result i32)))"#;
        let request = "i32.const 16 i32.const 2 i32.const 16 i32.const 2 i32.const 32 i32.const 10 call $request drop";
        let guest = module(&format!("{request} i64.const 137438953474"), import);
        let outcome = call(
            &guest,
            Some(Box::new(|_, request| {
                let request = request.context("missing named request")?;
                assert_eq!(request.name, "ok");
                assert_eq!(request.body, b"ok");
                Ok(b"{}".to_vec())
            })),
        );
        assert_eq!(outcome.output.unwrap(), b"{}");

        let oversized_request = request.replace(
            "i32.const 16 i32.const 2 i32.const 32",
            "i32.const 16 i32.const 16385 i32.const 32",
        );
        let oversized = module(&format!("{oversized_request} i64.const 0"), import);
        assert!(!call(&oversized, Some(Box::new(|_, _| unreachable!()))).called);
    }

    #[test]
    fn wasm_named_https_preserves_upstream_throttling() {
        let import = r#"(import "billcraft_supplier_v1" "https_request" (func $request (param i32 i32 i32 i32 i32 i32) (result i32)))"#;
        let guest = module(
            "i32.const 16 i32.const 2 i32.const 16 i32.const 2 i32.const 32 i32.const 10 call $request drop i64.const 0",
            import,
        );
        let run = |error| call(&guest, Some(Box::new(|_, _| Err(error))));
        let throttled = run(super::super::host::Throttled {
            retry_after_seconds: 31,
        }
        .into());
        let reply = super::super::service::guest_failure(&throttled.output.unwrap_err());
        assert_eq!(reply.status, LookupStatus::Unavailable);
        assert_eq!(reply.retry_after_seconds, Some(31));
        assert_eq!(reply.retry_scope, contract_v2::RetryScope::Service);

        let failed = run(anyhow!("Invalid SOAP response"));
        let reply = super::super::service::guest_failure(&failed.output.unwrap_err());
        assert_eq!(reply.status, LookupStatus::ServiceError);
        assert_eq!(reply.retry_after_seconds, None);
    }

    #[test]
    fn named_https_manifest_requires_explicit_public_endpoints() {
        let mut def: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/plugins/synthetic-trade.json"
        ))
        .unwrap();
        let endpoint = serde_json::json!({
            "name": "lookup", "url": "https://registry.example/search",
            "method": "POST", "content_type": "application/xml",
        });
        def["hostCapability"] = serde_json::json!({
            "kind": "https_endpoints", "endpoints": [endpoint],
        });
        assert!(Package::from_definition(&def).is_ok());
        def["hostCapability"]["endpoints"] = serde_json::json!([endpoint, endpoint]);
        assert!(Package::from_definition(&def).is_err());
        def["hostCapability"]["endpoints"] = serde_json::json!([endpoint]);
        def["hostCapability"]["endpoints"][0]["url"] =
            serde_json::json!("http://registry.example/search");
        assert!(Package::from_definition(&def).is_err());
    }

    #[test]
    fn wasm_rejects_host_calls_during_discovery_and_undeclared_imports() {
        let guest = wat::parse_str(r#"(module
            (import "wasi_snapshot_preview1" "environ_sizes_get" (func (param i32 i32) (result i32)))
            (memory (export "memory") 1)
            (func (export "alloc") (param i32) (result i32) i32.const 0)
            (func (export "invoke") (param i32 i32 i32) (result i64) i64.const 0)
        )"#).unwrap();
        let mut def: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/plugins/synthetic-trade.json"
        ))
        .unwrap();
        def["wasm"] = crate::plugin_store::wasm_archive::test_digest(&guest);
        let package = Package::from_definition(&def).unwrap().bind_module(guest);
        assert!(package
            .validate(&def)
            .unwrap_err()
            .to_string()
            .contains("undeclared"));
        let module = module(
            "i32.const 0 i32.const 2 call $exchange drop i64.const 0",
            r#"(import "billcraft_supplier_v1" "exchange" (func $exchange (param i32 i32) (result i32)))"#,
        );
        assert!(invoke(
            &module,
            DISCOVER,
            b"{}",
            None,
            Instant::now() + Duration::from_secs(2)
        )
        .output
        .is_err());
    }
}
