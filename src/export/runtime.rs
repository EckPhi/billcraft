use super::host::Invocation;
use super::package::Manifest;
use crate::model::FailureCode;
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wasmtime::{
    Caller, ExternType, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, ValType,
};

const MAX_MESSAGE: usize = 2 * 1024 * 1024;
/// Fuel for a call, plus a share for each byte of the input and of host replies, so a batch can grow
/// with its documents.
const BASE_FUEL: u64 = 25_000_000;
const FUEL_PER_BYTE: u64 = 1_000;
/// Time for the guest to report a delivery that finished just before the deadline.
const REPORT_GRACE: Duration = Duration::from_secs(5);
/// Slowest upload an email delivery allows for, in bytes per second.
const MIN_MAIL_RATE: u64 = 32 * 1024;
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
    /// What a completed delivery left out.
    note: Option<String>,
    error: Option<String>,
    code: Option<String>,
    documents: Option<Vec<DocumentOutcome>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentOutcome {
    id: String,
    reference: Option<String>,
    error: Option<String>,
    code: Option<String>,
}

/// A failed delivery. Exporters that predate failure codes leave `code` empty.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub code: Option<FailureCode>,
    pub message: String,
    /// The record that a partial delivery already created.
    pub reference: Option<String>,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Failure {}

impl Failure {
    pub fn new(code: FailureCode, message: impl std::fmt::Display) -> Self {
        Self {
            code: Some(code),
            message: message.to_string(),
            reference: None,
        }
    }

    /// The failure an error carries, or its text without a code.
    pub fn from_error(error: anyhow::Error) -> Self {
        error.downcast().unwrap_or_else(|error| Self {
            code: None,
            message: format!("{error:#}"),
            reference: None,
        })
    }

    /// Give an error a code, unless it already has one.
    pub fn with_code(code: FailureCode) -> impl Fn(anyhow::Error) -> anyhow::Error {
        move |error| {
            let mut failure = Self::from_error(error);
            failure.code.get_or_insert(code);
            failure.into()
        }
    }
}

pub enum Report {
    /// The reference, and what the delivery left out.
    Shared(String, Option<String>),
    Documents(std::collections::BTreeMap<String, std::result::Result<String, Failure>>),
}

impl Report {
    pub fn shared(self) -> Result<String> {
        match self {
            Self::Shared(reference, _) => Ok(reference),
            Self::Documents(_) => anyhow::bail!("Expected a shared exporter result"),
        }
    }
}

pub fn module(manifest: &Manifest, bytes: &[u8]) -> Result<Module> {
    crate::plugin_store::wasm_archive::verify_module(bytes, &manifest.wasm.sha256)?;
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
    let module = Module::new(engine()?, bytes).context("Invalid exporter module")?;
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
    // The exporter reads the reply, so a long one must not use up what the delivery needs.
    let fuel = caller.get_fuel()?;
    caller.set_fuel(fuel.saturating_add(FUEL_PER_BYTE * bytes.len() as u64))?;
    Ok(bytes.len() as i32)
}

fn invoke(
    manifest: Manifest,
    bytes: Arc<Vec<u8>>,
    host: Invocation,
    operation: Operation,
    input: Value,
) -> Result<Report> {
    let input = serde_json::to_vec(&input)?;
    ensure!(input.len() <= MAX_MESSAGE, "Exporter input exceeds limit");
    let module = module(&manifest, &bytes)?;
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
    store.set_fuel(BASE_FUEL + FUEL_PER_BYTE * input.len() as u64)?;
    store.set_epoch_deadline(
        ((deadline + REPORT_GRACE)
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
    let result = invoke
        .call(&mut store, (operation as i32, ptr, input.len() as u32))
        .map_err(|error| {
            error.downcast_ref::<super::host::Denied>().map_or_else(
                || anyhow::anyhow!("Exporter execution failed"),
                |denied| anyhow::anyhow!("{denied}"),
            )
        })
        .and_then(|output| report(&store, memory, output, operation, deadline));
    let host = store.data().host.as_ref().unwrap();
    // Whatever went wrong, a record may exist once a request arrived. Only the exporter can know
    // better, for example that the request was a preliminary upload, and says so with a code.
    result.map_err(|error| {
        let mut failure = Failure::from_error(error);
        if failure.code.is_none() && host.may_have_delivered() {
            failure.code = Some(FailureCode::PartialDelivery);
        }
        if failure.code == Some(FailureCode::PartialDelivery) && failure.reference.is_none() {
            failure.reference = host.created_id();
        }
        failure.into()
    })
}

/// Read a failure the exporter reported.
fn failure(
    host: &Invocation,
    error: &str,
    code: Option<String>,
    reference: Option<String>,
) -> Result<Failure> {
    let code = code.map(|code| {
        match serde_json::from_value(Value::String(code)).unwrap_or(FailureCode::PermanentFailure) {
            // Exporters built before 500, 502 and 504 counted as unanswered return these for them.
            FailureCode::TemporaryFailure | FailureCode::ServiceUnavailable
                if host.record_uncertain() =>
            {
                FailureCode::PartialDelivery
            }
            code => code,
        }
    });
    ensure!(
        reference.is_none() || code == Some(FailureCode::PartialDelivery),
        "Only a partial delivery can report an error and a reference"
    );
    ensure!(
        reference.as_ref().is_none_or(|text| text.len() <= 4096),
        "Exporter reference exceeds limit"
    );
    Ok(Failure {
        code,
        message: host.redact(&error.chars().take(1000).collect::<String>()),
        reference: reference
            .filter(|text| !text.trim().is_empty())
            .map(|text| host.redact(&text)),
    })
}

/// Read and check the result the exporter returned.
fn report(
    store: &Store<State>,
    memory: wasmtime::Memory,
    output: u64,
    operation: Operation,
    deadline: Instant,
) -> Result<Report> {
    // The host refuses calls after the deadline. A delivery it already made still counts.
    ensure!(
        Instant::now() <= deadline || store.data().host.as_ref().unwrap().delivered(),
        "Exporter deadline elapsed"
    );
    let offset = (output >> 32) as usize;
    let size = (output as u32) as usize;
    ensure!(size <= 128 * 1024, "Exporter result exceeds limit");
    let bytes = memory
        .data(store)
        .get(offset..offset.saturating_add(size))
        .context("Invalid exporter result buffer")?;
    let result: Outcome = serde_json::from_slice(bytes).context("Invalid exporter result")?;
    let host = store.data().host.as_ref().unwrap();
    ensure!(
        result.code.is_none() || result.error.is_some(),
        "Exporter returned a failure code without an error"
    );
    ensure!(
        result.note.is_none() || result.reference.is_some() && result.error.is_none(),
        "Exporter returned a note without a delivery"
    );
    match (result.reference, result.error, result.documents) {
        (Some(reference), None, None) => {
            ensure!(
                operation == Operation::Validate
                    || operation == Operation::Test
                    || host.delivered(),
                "Exporter did not perform a delivery"
            );
            ensure!(reference.len() <= 4096, "Exporter reference exceeds limit");
            let note = result
                .note
                .filter(|note| !note.trim().is_empty())
                .map(|note| host.redact(&note.chars().take(1000).collect::<String>()));
            Ok(Report::Shared(host.redact(&reference), note))
        }
        (reference, Some(error), None) => {
            // After a request arrived, do not rely on a code this version cannot interpret.
            let code = result
                .code
                .filter(|code| known(code) || !host.may_have_delivered());
            Err(failure(host, &error, code, reference)?.into())
        }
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
                    (Some(reference), None)
                        if document.code.is_none()
                            && host.delivered()
                            && reference.len() <= 4096 =>
                    {
                        Ok(host.redact(&reference))
                    }
                    // One accepted request can reject some of its documents, so a missing code
                    // suggests a partial delivery only if a request was not answered.
                    (reference, Some(error)) => {
                        let mut code = document.code;
                        if host.uncertain() && !code.as_deref().is_some_and(known) {
                            code = Some("partial_delivery".into());
                        }
                        Err(failure(host, &error, code, reference)?)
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

fn known(code: &str) -> bool {
    code == "permanent_failure"
        || serde_json::from_value::<FailureCode>(code.into())
            .is_ok_and(|code| code != FailureCode::PermanentFailure)
}

pub async fn acquire() -> Result<tokio::sync::SemaphorePermit<'static>> {
    Ok(RUNS.acquire().await?)
}

#[cfg(test)]
thread_local! {
    /// Shortens deliveries started from this test's thread.
    pub static TEST_DELIVERY_TIME: std::cell::Cell<Option<Duration>> =
        const { std::cell::Cell::new(None) };
}

/// How long a delivery may take, given the size of its email attachments.
fn delivery_time(mail_bytes: u64) -> Duration {
    #[cfg(test)]
    if let Some(limit) = TEST_DELIVERY_TIME.get() {
        return limit;
    }
    // Base64 with line breaks adds 37%.
    let encoded = mail_bytes.saturating_mul(137) / 100;
    Duration::from_secs(90 + encoded / MIN_MAIL_RATE)
}

pub async fn run(
    permit: tokio::sync::SemaphorePermit<'static>,
    manifest: Manifest,
    bytes: Arc<Vec<u8>>,
    mut host: Invocation,
    operation: Operation,
    input: Value,
) -> Result<Report> {
    host.deadline = Instant::now()
        + if matches!(operation, Operation::One | Operation::Batch) {
            delivery_time(host.mail_bytes())
        } else {
            Duration::from_secs(10)
        };
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        invoke(manifest, bytes, host, operation, input)
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_deadline_grows_with_the_attachments() {
        assert_eq!(delivery_time(0), Duration::from_secs(90));
        let large = delivery_time(100 * 1024 * 1024);
        assert!(large > Duration::from_secs(60 * 60), "{large:?}");
    }
}
