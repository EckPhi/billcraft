use super::host::Invocation;
use super::package::Manifest;
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use wasmtime::{
    Caller, ExternType, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, ValType,
};

pub const MAX_ARTIFACT: usize = (1024 * 1024usize).div_ceil(3) * 4;
const MAX_MESSAGE: usize = 2 * 1024 * 1024;
static MODULES: Mutex<VecDeque<(String, Module)>> = Mutex::new(VecDeque::new());
static RUNS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Validate,
    Test,
    One,
    Batch,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Outcome {
    reference: Option<String>,
    error: Option<String>,
    documents: Option<Vec<DocumentOutcome>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentOutcome {
    id: String,
    reference: Option<String>,
    error: Option<String>,
}

pub enum Report {
    Shared(String),
    Documents(std::collections::BTreeMap<String, std::result::Result<String, String>>),
}

impl Report {
    pub fn shared(self) -> Result<String> {
        match self {
            Self::Shared(reference) => Ok(reference),
            Self::Documents(_) => anyhow::bail!("Expected a shared exporter result"),
        }
    }
}

pub fn module(manifest: &Manifest) -> Result<Module> {
    let bytes = STANDARD
        .decode(&manifest.wasm.base64)
        .context("Invalid exporter Wasm bytes")?;
    ensure!(
        bytes.len() <= 1024 * 1024
            && bytes.starts_with(b"\0asm\x01\0\0\0")
            && crate::store::hex(&Sha256::digest(&bytes)) == manifest.wasm.sha256,
        "Invalid exporter Wasm artifact"
    );
    {
        let mut cache = MODULES.lock().unwrap();
        if let Some(index) = cache
            .iter()
            .position(|(hash, _)| hash == &manifest.wasm.sha256)
        {
            let item = cache.remove(index).unwrap();
            let module = item.1.clone();
            cache.push_back(item);
            return Ok(module);
        }
    }
    use crate::supplier::wasm::{engine, signature};
    let module = Module::new(engine()?, &bytes).context("Invalid exporter module")?;
    let mut imports = module.imports();
    if let Some(import) = imports.next() {
        ensure!(
            import.module() == "billcraft_exporter_v1"
                && import.name() == "call"
                && signature(import.ty(), 4, ValType::I32)
                && imports.next().is_none(),
            "Unsupported exporter Wasm import"
        );
    }
    drop(imports);
    ensure!(
        module
            .get_export("alloc")
            .is_some_and(|ty| signature(ty, 1, ValType::I32))
            && module
                .get_export("invoke")
                .is_some_and(|ty| signature(ty, 3, ValType::I64))
            && matches!(module.get_export("memory"), Some(ExternType::Memory(mem)) if !mem.is_64() && !mem.is_shared()),
        "Exporter module is missing required exports"
    );
    let mut cache = MODULES.lock().unwrap();
    if cache.len() >= 16 {
        cache.pop_front();
    }
    cache.push_back((manifest.wasm.sha256.clone(), module.clone()));
    Ok(module)
}

struct State {
    limits: StoreLimits,
    host: Option<Invocation>,
}

fn guest_call(
    mut caller: Caller<'_, State>,
    ptr: u32,
    len: u32,
    out: u32,
    capacity: u32,
) -> Result<i32> {
    ensure!(
        len as usize <= MAX_MESSAGE && capacity as usize <= MAX_MESSAGE,
        "Exporter host message exceeds limit"
    );
    let memory = caller
        .get_export("memory")
        .and_then(|e| e.into_memory())
        .context("Missing exporter memory")?;
    let bytes = memory
        .data(&caller)
        .get(ptr as usize..(ptr as usize).saturating_add(len as usize))
        .context("Invalid exporter host input")?;
    let request = serde_json::from_slice(bytes).context("Invalid exporter host request")?;
    let size = memory.data_size(&caller);
    ensure!(
        (out as usize)
            .checked_add(capacity as usize)
            .is_some_and(|end| end <= size),
        "Invalid exporter host output"
    );
    let host = caller
        .data_mut()
        .host
        .as_mut()
        .context("Exporter host access is unavailable")?;
    let response = host.call(request)?;
    let bytes = serde_json::to_vec(&response)?;
    ensure!(
        bytes.len() <= capacity as usize,
        "Exporter host response exceeds guest buffer"
    );
    memory.write(&mut caller, out as usize, &bytes)?;
    Ok(bytes.len() as i32)
}

fn invoke(
    manifest: Manifest,
    host: Invocation,
    operation: Operation,
    input: Value,
) -> Result<Report> {
    let input = serde_json::to_vec(&input)?;
    ensure!(input.len() <= MAX_MESSAGE, "Exporter input exceeds limit");
    let module = module(&manifest)?;
    let mut linker = Linker::new(module.engine());
    linker.func_wrap("billcraft_exporter_v1", "call", guest_call)?;
    let deadline = host.deadline;
    let mut store = Store::new(
        module.engine(),
        State {
            limits: StoreLimitsBuilder::new()
                .memory_size(32 * 1024 * 1024)
                .memories(1)
                .instances(1)
                .table_elements(1024)
                .build(),
            host: None,
        },
    );
    store.limiter(|s| &mut s.limits);
    store.set_fuel(25_000_000)?;
    store.set_epoch_deadline(
        (deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u64)
            .div_ceil(crate::supplier::wasm::TICK_MS)
            .max(1),
    );
    let instance = linker.instantiate(&mut store, &module)?;
    let alloc = instance.get_typed_func::<u32, u32>(&mut store, "alloc")?;
    let invoke = instance.get_typed_func::<(i32, u32, u32), u64>(&mut store, "invoke")?;
    let memory = instance
        .get_memory(&mut store, "memory")
        .context("Missing exporter memory")?;
    let ptr = alloc.call(&mut store, input.len() as u32)?;
    memory.write(&mut store, ptr as usize, &input)?;
    store.data_mut().host = Some(host);
    let output = invoke
        .call(&mut store, (operation as i32, ptr, input.len() as u32))
        .map_err(|error| {
            error.downcast_ref::<super::host::Denied>().map_or_else(
                || anyhow::anyhow!("Exporter execution failed"),
                |denied| anyhow::anyhow!("{denied}"),
            )
        })?;
    ensure!(Instant::now() <= deadline, "Exporter deadline elapsed");
    let offset = (output >> 32) as usize;
    let size = (output as u32) as usize;
    ensure!(size <= 128 * 1024, "Exporter result exceeds limit");
    let bytes = memory
        .data(&store)
        .get(offset..offset.saturating_add(size))
        .context("Invalid exporter result buffer")?;
    let result: Outcome = serde_json::from_slice(bytes).context("Invalid exporter result")?;
    let host = store.data().host.as_ref().unwrap();
    match (result.reference, result.error, result.documents) {
        (Some(reference), None, None) => {
            ensure!(
                operation == Operation::Validate
                    || operation == Operation::Test
                    || host.delivered(),
                "Exporter did not perform a delivery"
            );
            ensure!(reference.len() <= 4096, "Exporter reference exceeds limit");
            Ok(Report::Shared(host.redact(&reference)))
        }
        (None, Some(error), None) => anyhow::bail!(
            "{}",
            host.redact(&error.chars().take(1000).collect::<String>())
        ),
        (None, None, Some(documents)) if operation == Operation::Batch => {
            let ids = host.document_ids();
            ensure!(
                documents.len() == ids.len(),
                "Exporter returned a partial batch report"
            );
            let mut reports = std::collections::BTreeMap::new();
            for document in documents {
                ensure!(
                    ids.contains(document.id.as_str()),
                    "Exporter returned an unknown document ID"
                );
                let report = match (document.reference, document.error) {
                    (Some(reference), None) if host.delivered() && reference.len() <= 4096 => {
                        Ok(host.redact(&reference))
                    }
                    (None, Some(error)) => {
                        Err(host.redact(&error.chars().take(1000).collect::<String>()))
                    }
                    _ => anyhow::bail!("Invalid exporter document result"),
                };
                ensure!(
                    reports.insert(document.id, report).is_none(),
                    "Exporter returned a duplicate document ID"
                );
            }
            Ok(Report::Documents(reports))
        }
        _ => anyhow::bail!("Invalid exporter result"),
    }
}

pub async fn acquire() -> Result<tokio::sync::SemaphorePermit<'static>> {
    Ok(RUNS.acquire().await?)
}

pub async fn run(
    permit: tokio::sync::SemaphorePermit<'static>,
    manifest: Manifest,
    mut host: Invocation,
    operation: Operation,
    input: Value,
) -> Result<Report> {
    host.deadline = Instant::now()
        + if matches!(operation, Operation::One | Operation::Batch) {
            Duration::from_secs(90)
        } else {
            Duration::from_secs(10)
        };
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        invoke(manifest, host, operation, input)
    })
    .await?
}
