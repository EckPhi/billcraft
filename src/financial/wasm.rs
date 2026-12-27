use super::contract::{Invocation, Operation, ProviderError, Reply};
use super::transport::{CallResult, Exchange, MAX_BODY};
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
const MAX_READ_CALLS: u8 = 8;
static RUNS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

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
    deadline: Instant,
    calls: u8,
    enabled: bool,
    write_may_have_reached_erp: bool,
    uncertain_write: bool,
}

fn guest_call(
    mut caller: Caller<'_, State>,
    ptr: u32,
    len: u32,
    out: u32,
    capacity: u32,
) -> Result<u32> {
    let state = caller.data();
    let max_calls = if state.operation == Operation::UpsertInvoice {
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
        call,
        state.deadline,
    );
    if state.operation == Operation::UpsertInvoice {
        state.write_may_have_reached_erp = matches!(
            result,
            CallResult::Ok(_) | CallResult::Error(ProviderError::UncertainWrite)
        );
        state.uncertain_write = matches!(result, CallResult::Error(ProviderError::UncertainWrite));
    }
    let bytes = serde_json::to_vec(&result)?;
    ensure!(
        bytes.len() <= capacity as usize,
        "Financial exchange exceeds output capacity"
    );
    memory.write(&mut caller, out as usize, &bytes)?;
    Ok(bytes.len() as u32)
}

pub async fn execute(module: Module, exchange: Arc<dyn Exchange>, request: Invocation) -> Reply {
    let Ok(permit) = RUNS.acquire().await else {
        return Reply::Error(ProviderError::Unavailable);
    };
    // Move the permit to the worker so cancelling the caller cannot raise the concurrency limit.
    let task_failure = if request.request.operation() == Operation::UpsertInvoice {
        ProviderError::UncertainWrite
    } else {
        ProviderError::Unavailable
    };
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        run(&module, exchange, request)
    })
    .await
    .unwrap_or(Reply::Error(task_failure))
}

fn run(module: &Module, exchange: Arc<dyn Exchange>, request: Invocation) -> Reply {
    let idempotency_key = match &request.request {
        super::contract::Request::UpsertInvoice(draft) => {
            use sha2::{Digest, Sha256};
            let identity = (
                "billcraft-financial-v1",
                &request.scope,
                &draft.document,
                &draft.idempotency_key,
            );
            let Ok(encoded) = serde_json::to_vec(&identity) else {
                return Reply::Error(ProviderError::InvalidRequest);
            };
            Some(crate::store::hex(&Sha256::digest(encoded)))
        }
        _ => None,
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
            operation: request.request.operation(),
            idempotency_key,
            deadline: Instant::now() + TIMEOUT,
            calls: 0,
            enabled: false,
            write_may_have_reached_erp: false,
            uncertain_write: false,
        },
    );
    let outcome = invoke(module, &mut store, &request);
    if store.data().uncertain_write
        || (store.data().write_may_have_reached_erp
            && !matches!(
                &outcome,
                Ok(Reply::Ok(_)) | Ok(Reply::Error(ProviderError::Conflict))
            ))
    {
        return Reply::Error(ProviderError::UncertainWrite);
    }
    outcome.unwrap_or(Reply::Error(ProviderError::Unavailable))
}

fn invoke(module: &Module, store: &mut Store<State>, request: &Invocation) -> Result<Reply> {
    let input = serde_json::to_vec(request)?;
    ensure!(
        input.len() <= MAX_MESSAGE,
        "Financial integration request exceeds limit"
    );
    let mut linker = Linker::new(module.engine());
    linker.func_wrap(ABI, "call", guest_call)?;
    store.limiter(|state| &mut state.limits);
    store.set_fuel(25_000_000)?;
    store.set_epoch_deadline((TIMEOUT.as_millis() as u64).div_ceil(TICK_MS));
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
