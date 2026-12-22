use super::contract::{Capabilities, LookupStatus, ProviderResult, Record, Settlement};
use anyhow::{anyhow, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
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

pub const MAX_MODULE: usize = 1024 * 1024;
pub const MAX_INPUT: usize = 16 * 1024;
pub const MAX_OUTPUT: usize = 128 * 1024;
const MAX_MEMORY: usize = 16 * 1024 * 1024;
const FUEL: u64 = 10_000_000;
pub const MAX_TIMEOUT_MS: u64 = 2_000;
const TICK_MS: u64 = 5;
pub const DISCOVER: i32 = 0;
pub const LOOKUP: i32 = 1;
pub const RECONCILE: i32 = 2;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Capability {
    Local,
    SyntheticReceipt,
    Https {
        lookup: String,
        reconcile: Option<String>,
    },
}

impl Capability {
    fn exchange(&self) -> bool {
        !matches!(self, Self::Local)
    }
}

#[derive(Clone)]
pub struct Package {
    pub capabilities: Capabilities,
    pub access: Capability,
    pub digest: String,
}

impl Package {
    pub fn from_definition(def: &Value) -> Result<Self> {
        ensure!(
            def["id"].as_str().is_some_and(label),
            "Invalid supplier package ID"
        );
        ensure!(
            def["contractVersion"].as_u64() == Some(super::contract::CONTRACT_VERSION),
            "Unsupported supplier lookup contract version"
        );
        ensure!(
            def["wasmAbiVersion"].as_u64() == Some(1),
            "Unsupported supplier Wasm ABI version"
        );
        let caps: Capabilities = serde_json::from_value(def["capabilities"].clone())
            .context("Invalid supplier capabilities")?;
        let access: Capability = serde_json::from_value(def["hostCapability"].clone())
            .context("Invalid supplier host capability")?;
        let policy = &caps.policy;
        ensure!(
            (10..=MAX_TIMEOUT_MS).contains(&policy.timeout_ms)
                && (1..=600).contains(&policy.requests_per_minute),
            "Invalid supplier timeout or quota"
        );
        ensure!(
            caps.jurisdiction.len() == 2
                && caps.jurisdiction.bytes().all(|b| b.is_ascii_uppercase())
                && caps.identifiers.len() <= 16
                && (!caps.identifiers.is_empty() || caps.name_and_locality),
            "Invalid supplier query capabilities"
        );
        for (index, item) in caps.identifiers.iter().enumerate() {
            ensure!(
                label(&item.namespace)
                    && !caps.identifiers[..index]
                        .iter()
                        .any(|other| other.namespace == item.namespace),
                "Invalid or duplicate supplier identifier namespace"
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
            Capability::Local => ensure!(
                !policy.requires_credential && policy.charge.is_none(),
                "Local Wasm providers cannot request credentials or charges"
            ),
            Capability::SyntheticReceipt => ensure!(
                def["id"] == "synthetic-company"
                    && policy.requires_credential
                    && policy
                        .charge
                        .as_ref()
                        .is_some_and(|c| c.currency == "EUR" && c.maximum_minor == 2),
                "Synthetic receipts are reserved for the synthetic company provider"
            ),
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
        let digest = def["wasm"]["sha256"]
            .as_str()
            .filter(|s| {
                s.len() == 64
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
            .context("Invalid supplier Wasm digest")?
            .to_owned();
        Ok(Self {
            capabilities: caps,
            access,
            digest,
        })
    }

    pub fn module(&self, definition: &Value) -> Result<Module> {
        let artifact = definition["wasm"]
            .as_object()
            .context("Missing supplier Wasm artifact")?;
        ensure!(
            artifact.len() == 2,
            "Unsupported supplier Wasm artifact field"
        );
        let raw = artifact
            .get("base64")
            .and_then(Value::as_str)
            .context("Missing supplier Wasm bytes")?;
        ensure!(
            raw.len() <= MAX_MODULE.div_ceil(3) * 4,
            "Supplier Wasm artifact is too large"
        );
        let bytes = STANDARD
            .decode(raw)
            .context("Invalid base64 supplier Wasm artifact")?;
        ensure!(
            bytes.len() <= MAX_MODULE && bytes.starts_with(b"\0asm\x01\0\0\0"),
            "Invalid core Wasm module"
        );
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == self.digest,
            "Supplier Wasm digest mismatch"
        );

        if let Some(module) = self.cached_module() {
            return Ok(module);
        }
        let module = Module::new(engine()?, &bytes).context("Invalid supplier Wasm module")?;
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

    pub fn validate(&self, def: &Value) -> Result<()> {
        let module = self.module(def)?;
        let imports = module.imports().collect::<Vec<_>>();
        ensure!(
            imports.len() == usize::from(self.access.exchange())
                && imports.iter().all(|i| i.module() == "billcraft_supplier_v1"
                    && i.name() == "exchange"
                    && signature(i.ty(), 2, ValType::I32)),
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
        let discovered: Capabilities =
            serde_json::from_slice(&output).context("Invalid Wasm discovery result")?;
        ensure!(
            discovered == self.capabilities,
            "Wasm discovery differs from the supplier manifest"
        );
        Ok(())
    }
}

fn label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn signature(ty: ExternType, params: usize, result: ValType) -> bool {
    matches!(ty, ExternType::Func(f) if f.params().len() == params && f.params().all(|ty| matches!(ty, ValType::I32))
        && f.results().len() == 1 && f.results().all(|ty| ValType::eq(&ty, &result)))
}

static ENGINE: LazyLock<Result<Engine>> = LazyLock::new(|| {
    let mut config = Config::new();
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
pub static VALIDATIONS: Semaphore = Semaphore::const_new(2);

fn engine() -> Result<&'static Engine> {
    ENGINE
        .as_ref()
        .map_err(|error| anyhow!("Supplier runtime unavailable: {error:#}"))
}

pub type Exchange = Box<dyn FnOnce(&mut Settlement) -> Result<Vec<u8>> + Send>;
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
        exchange,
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
        if module.imports().len() != 0 {
            linker.func_wrap(
                "billcraft_supplier_v1",
                "exchange",
                move |mut caller: Caller<'_, Invocation>, ptr: u32, capacity: u32| -> Result<i32> {
                    let len = capacity as usize;
                    ensure!(
                        len <= MAX_OUTPUT && Instant::now() < deadline,
                        "Supplier host call exceeds limits"
                    );
                    let memory = caller
                        .get_export("memory")
                        .and_then(|export| export.into_memory())
                        .context("Missing guest memory")?;
                    let start = ptr as usize;
                    ensure!(
                        start
                            .checked_add(len)
                            .is_some_and(|end| end <= memory.data_size(&caller)),
                        "Invalid supplier host output buffer"
                    );
                    let call = caller
                        .data_mut()
                        .exchange
                        .take()
                        .context("Supplier host capability is unavailable or already used")?;
                    caller.data_mut().called = true;
                    let payload = call(&mut caller.data_mut().settlement)?;
                    ensure!(
                        payload.len() <= len,
                        "Supplier host output exceeds guest buffer"
                    );
                    memory.write(&mut caller, start, &payload)?;
                    Ok(payload.len() as i32)
                },
            )?;
        }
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

pub async fn run_blocking<T: Send + 'static>(
    deadline: Instant,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    let permit = tokio::time::timeout_at(deadline.into(), INVOCATIONS.acquire()).await??;
    // If the blocking pool is busy, cancel work that has yet to start. Once
    // running, keep its settlement result even when a submitted request times out.
    let claimed = Arc::new(AtomicBool::new(false));
    let worker_claim = Arc::clone(&claimed);
    let mut worker = tokio::task::spawn_blocking(move || {
        let _permit = permit;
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
) -> Outcome {
    run_blocking(deadline, move || {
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
    caps: &Capabilities,
    retrieved_at: chrono::DateTime<chrono::Utc>,
) -> Result<ProviderResult> {
    let mut result: ProviderResult =
        serde_json::from_slice(output).context("Invalid supplier evidence")?;
    let valid_record = |record: &Record| {
        record.jurisdiction == caps.jurisdiction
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
            },
        "Inconsistent supplier result"
    );
    for candidate in &mut result.candidates {
        ensure!(valid_record(&candidate.record), "Invalid supplier record");
    }
    if let Some(vat) = &mut result.vat {
        ensure!(
            valid_record(&vat.registration)
                && vat.registration.kind == super::contract::RecordKind::VatRegistration
                && vat
                    .request_reference
                    .as_ref()
                    .is_none_or(|value| value.len() <= 300),
            "Invalid VAT evidence"
        );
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
                run_blocking(deadline, move || started.fetch_add(1, Ordering::Relaxed)),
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
            Some(Box::new(move |settlement| {
                invoked.fetch_add(1, Ordering::Relaxed);
                *settlement = Settlement::Uncharged;
                Ok(b"{}".to_vec())
            })),
        );
        assert!(outcome.output.is_err());
        assert_eq!(counter.load(Ordering::Relaxed), 1);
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
        def["wasm"] = serde_json::json!({"base64":STANDARD.encode(&guest), "sha256":format!("{:x}", Sha256::digest(&guest))});
        let package = Package::from_definition(&def).unwrap();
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
