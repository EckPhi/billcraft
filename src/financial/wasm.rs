use super::contract::{Invocation, Operation, ProviderError, Reply};
use super::transport::{CallResult, Exchange, Original, MAX_BODY};
use crate::plugin_store::wasm_archive::{manifest_digest, verify_module};
use crate::supplier::wasm::{engine, signature, TICK_MS};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wasmtime::{
    Caller, ExternType, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, ValType,
};

const ABI: &str = "billcraft_financial_v1";
const MAX_MESSAGE: usize = 2 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);
/// Leaves time for the adapter to report an upload that used its whole attempt.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);
/// A little longer than the request that waits for changes in the ERP.
const WAITING_TIMEOUT: Duration = Duration::from_secs(45);
const MAX_READ_CALLS: u8 = 8;
const BASE_FUEL: u64 = 25_000_000;
const FUEL_PER_BYTE: u64 = 1_000;
pub(super) const MAX_RUNS: u32 = 4;
pub(super) static RUNS: tokio::sync::Semaphore =
    tokio::sync::Semaphore::const_new(MAX_RUNS as usize);
/// Requests that wait for changes or a file spend their time idle, so they must not use up the runs above.
pub(super) static WAITING_RUNS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(64);
pub type Permit = tokio::sync::SemaphorePermit<'static>;

pub fn module(definition: &Value, bytes: &[u8]) -> Result<Module> {
    verify_module(bytes, manifest_digest(definition)?)?;
    let module = Module::new(engine()?, bytes).context("Invalid financial integration module")?;
    let mut imports = module.imports();
    if let Some(import) = imports.next() {
        ensure!(
            import.module() == ABI
                && import.name() == "call"
                && signature(import.ty(), 4, ValType::I32)
                && imports.next().is_none(),
            "Unsupported financial integration Wasm import"
        );
    }
    drop(imports);
    ensure!(
        module
            .get_export("alloc")
            .is_some_and(|ty| signature(ty, 1, ValType::I32))
            && module
                .get_export("invoke")
                .is_some_and(|ty| signature(ty, 2, ValType::I64))
            && matches!(module.get_export("memory"), Some(ExternType::Memory(mem)) if !mem.is_64() && !mem.is_shared()),
        "Financial integration module is missing required exports"
    );
    Ok(module)
}

struct State {
    limits: StoreLimits,
    exchange: Arc<dyn Exchange>,
    operation: Operation,
    idempotency_key: Option<String>,
    original: Option<Original>,
    deadline: Instant,
    calls: u8,
    enabled: bool,
    keyed_exchange: Option<Result<(), ProviderError>>,
}

fn guest_call(
    mut caller: Caller<'_, State>,
    ptr: u32,
    len: u32,
    out: u32,
    capacity: u32,
) -> Result<u32> {
    let state = caller.data();
    let max_calls = if state.idempotency_key.is_some() {
        1
    } else {
        MAX_READ_CALLS
    };
    ensure!(
        state.enabled && state.calls < max_calls && Instant::now() < state.deadline,
        "Financial exchange unavailable"
    );
    ensure!(
        len as usize <= MAX_MESSAGE && capacity as usize <= MAX_MESSAGE,
        "Financial exchange exceeds limit"
    );
    let memory = caller
        .get_export("memory")
        .and_then(|memory| memory.into_memory())
        .context("Missing financial integration memory")?;
    let bytes = memory
        .data(&caller)
        .get(ptr as usize..(ptr as usize).saturating_add(len as usize))
        .context("Invalid financial exchange input")?;
    let call: super::transport::Call =
        serde_json::from_slice(bytes).context("Invalid financial exchange input")?;
    ensure!(
        call.body.as_ref().is_none_or(|body| body.len() <= MAX_BODY)
            && (out as usize).saturating_add(capacity as usize) <= memory.data_size(&caller),
        "Invalid financial exchange size"
    );
    let state = caller.data_mut();
    state.calls += 1;
    let result = state.exchange.call(
        state.operation,
        state.idempotency_key.as_deref(),
        state.original.as_ref(),
        call,
        state.deadline,
    );
    if state.idempotency_key.is_some() {
        state.keyed_exchange = Some(match &result {
            CallResult::Ok(_) => Ok(()),
            CallResult::Error(error) => Err(*error),
        });
    }
    let bytes = serde_json::to_vec(&result)?;
    ensure!(
        bytes.len() <= capacity as usize,
        "Financial exchange exceeds output capacity"
    );
    memory.write(&mut caller, out as usize, &bytes)?;
    // Both reply size and call count are bounded. The epoch deadline also covers parsing.
    let remaining = caller.get_fuel()?;
    caller.set_fuel(remaining + FUEL_PER_BYTE * bytes.len() as u64)?;
    Ok(bytes.len() as u32)
}

/// `permit` comes from [`RUNS`]. The caller takes it before loading an original, so that waiting
/// uploads hold no files.
pub async fn execute(
    permit: Permit,
    module: Module,
    exchange: Arc<dyn Exchange>,
    request: Invocation,
    original: Option<Original>,
) -> Reply {
    // Move the permit to the worker so cancelling the caller cannot raise the concurrency limit.
    let task_failure = if request.request.operation().is_write() {
        ProviderError::UncertainWrite
    } else {
        ProviderError::Unavailable
    };
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        run(&module, exchange, request, original)
    })
    .await
    .unwrap_or(Reply::Error(task_failure))
}

fn run(
    module: &Module,
    exchange: Arc<dyn Exchange>,
    request: Invocation,
    original: Option<Original>,
) -> Reply {
    let operation = request.request.operation();
    let timeout = match operation {
        Operation::ReadUpload => UPLOAD_TIMEOUT,
        Operation::ReadChanges => WAITING_TIMEOUT,
        _ if original.is_some() => UPLOAD_TIMEOUT,
        _ => TIMEOUT,
    };
    let idempotency_key = match request.request.write_identity() {
        Some((document, key)) => {
            use sha2::{Digest, Sha256};
            // A lookup must send the key of the draft write. An upload is a separate write.
            let domain = if operation == Operation::AttachOriginal {
                "billcraft-financial-v1-original"
            } else {
                "billcraft-financial-v1"
            };
            let identity = (domain, &request.scope, document, key);
            let Ok(encoded) = serde_json::to_vec(&identity) else {
                return Reply::Error(ProviderError::InvalidRequest);
            };
            Some(crate::store::hex(&Sha256::digest(encoded)))
        }
        None => None,
    };
    let mut store = Store::new(
        module.engine(),
        State {
            limits: StoreLimitsBuilder::new()
                .memory_size(16 * 1024 * 1024)
                .memories(1)
                .instances(1)
                .tables(1)
                .table_elements(1024)
                .build(),
            exchange,
            operation,
            idempotency_key,
            original,
            deadline: Instant::now() + timeout,
            calls: 0,
            enabled: false,
            keyed_exchange: None,
        },
    );
    let outcome = invoke(module, &mut store, &request, timeout);
    if store.data().idempotency_key.is_some() {
        match (store.data().keyed_exchange, &outcome) {
            (Some(Err(error)), _) => return Reply::Error(error),
            // An ERP can report a refused precondition in a successful HTTP response.
            (Some(Ok(())), Ok(Reply::Ok(_) | Reply::Error(ProviderError::Conflict))) => {}
            (Some(Ok(())), _) if operation.is_write() => {
                return Reply::Error(ProviderError::UncertainWrite);
            }
            (None, Ok(Reply::Ok(_))) => return Reply::Error(ProviderError::Unavailable),
            _ => {}
        }
    }
    outcome.unwrap_or(Reply::Error(ProviderError::Unavailable))
}

fn invoke(
    module: &Module,
    store: &mut Store<State>,
    request: &Invocation,
    timeout: Duration,
) -> Result<Reply> {
    let input = serde_json::to_vec(request)?;
    ensure!(
        input.len() <= MAX_MESSAGE,
        "Financial integration request exceeds limit"
    );
    let mut linker = Linker::new(module.engine());
    linker.func_wrap(ABI, "call", guest_call)?;
    store.limiter(|state| &mut state.limits);
    store.set_fuel(BASE_FUEL + FUEL_PER_BYTE * input.len() as u64)?;
    store.set_epoch_deadline((timeout.as_millis() as u64).div_ceil(TICK_MS));
    let instance = linker.instantiate(&mut *store, module)?;
    let memory = instance
        .get_memory(&mut *store, "memory")
        .context("Missing financial integration memory")?;
    let alloc = instance.get_typed_func::<u32, u32>(&mut *store, "alloc")?;
    let invoke = instance.get_typed_func::<(u32, u32), u64>(&mut *store, "invoke")?;
    let ptr = alloc.call(&mut *store, input.len() as u32)?;
    memory.write(&mut *store, ptr as usize, &input)?;
    store.data_mut().enabled = true;
    let result = invoke.call(&mut *store, (ptr, input.len() as u32))?;
    let ptr = (result >> 32) as usize;
    let len = (result & u64::from(u32::MAX)) as usize;
    ensure!(
        len <= MAX_MESSAGE,
        "Financial integration response exceeds limit"
    );
    let bytes = memory
        .data(&*store)
        .get(ptr..ptr.saturating_add(len))
        .context("Invalid financial integration response")?;
    Ok(serde_json::from_slice(bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::financial::contract::{Data, Request, Scope, VERSION};
    use crate::financial::transport::Call;
    use crate::plugin_store::wasm_archive::test_digest;
    use serde_json::json;

    struct LargeReply;

    impl Exchange for LargeReply {
        fn call(
            &self,
            _: Operation,
            _: Option<&str>,
            _: Option<&Original>,
            _: Call,
            _: Instant,
        ) -> CallResult {
            CallResult::Ok("1".repeat(MAX_BODY))
        }
    }

    #[tokio::test]
    async fn fuel_allows_processing_a_maximum_size_exchange_reply() -> Result<()> {
        let reply = r#"{"status":"ok","data":{"operation":"capabilities","data":[]}}"#;
        let result = (1024_u64 << 32) | reply.len() as u64;
        let module_bytes = wat::parse_str(format!(
            r#"(module
                (import "billcraft_financial_v1" "call" (func $call (param i32 i32 i32 i32) (result i32)))
                (memory (export "memory") 10)
                (data (i32.const 512) "{{\22endpoint\22:\22large\22}}")
                (data (i32.const 1024) "{}")
                (func (export "alloc") (param i32) (result i32) i32.const 0)
                (func (export "invoke") (param i32 i32) (result i64)
                    (local $length i32) (local $index i32) (local $pass i32)
                    i32.const 512 i32.const 20 i32.const 4096 i32.const 600000 call $call local.set $length
                    ;; Model repeated byte scans for parsing and serializing the response.
                    (loop $passes
                        i32.const 0 local.set $index
                        (loop $scan
                            local.get $index i32.load8_u offset=4096 drop
                            local.get $index i32.const 1 i32.add local.tee $index
                            local.get $length i32.lt_u br_if $scan)
                        local.get $pass i32.const 1 i32.add local.tee $pass
                        i32.const 8 i32.lt_u br_if $passes)
                    i64.const {result}))"#,
            reply.replace('"', "\\22")
        ))?;
        let module = module(&json!({"wasm": test_digest(&module_bytes)}), &module_bytes)?;
        let reply = execute(
            RUNS.acquire().await?,
            module,
            Arc::new(LargeReply),
            Invocation {
                contract_version: VERSION,
                scope: Scope {
                    organization: "org".into(),
                    connection: "connection".into(),
                    company: "company".into(),
                },
                request: Request::Capabilities,
                cursor: None,
            },
            None,
        )
        .await;
        assert_eq!(reply, Reply::Ok(Data::Capabilities(vec![])));
        Ok(())
    }
}
