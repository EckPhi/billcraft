//! Runs OCR plugins. A plugin prepares a request and reads the answer. BillCraft adds the PDF and
//! the key, sends the request, and decides which of the recognized fields are supported by the
//! text. PLUGINS.md describes the contract.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Duration;
use wasmtime::{Engine, ExternType, Linker, Module, Store, StoreLimitsBuilder, ValType};

/// The plugin puts this where the request needs the PDF.
const PDF_DATA_URL: &str = "{{pdfDataUrl}}";
/// The answer of a provider has at most 8 MiB, but numbers can get longer when they are rewritten.
const MAX_MESSAGE: usize = 64 << 20;
const MAX_MEMORY: usize = 256 << 20;
/// More blocks are only left out, because a field does not need a position.
const MAX_BLOCKS: usize = 20_000;
const BASE_FUEL: u64 = 50_000_000;
const FUEL_PER_BYTE: u64 = 2_000;
const MAX_TIME: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
enum Operation {
    Prepare,
    Read,
}

/// Later versions can add fields. The contract version changes if BillCraft must not ignore one.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    name: String,
    kind: String,
    schema_version: u32,
    contract_version: u32,
    wasm_abi_version: u32,
    model: String,
    endpoints: BTreeMap<String, String>,
}

impl Manifest {
    fn parse(definition: Value) -> Result<Self> {
        let manifest: Self = serde_json::from_value(definition).context("Invalid OCR plugin")?;
        ensure!(
            manifest.kind == "ocr-provider"
                && [
                    manifest.schema_version,
                    manifest.contract_version,
                    manifest.wasm_abi_version
                ] == [1; 3],
            "Unsupported OCR plugin version"
        );
        ensure!(
            label(&manifest.name) && label(&manifest.model) && !manifest.endpoints.is_empty(),
            "OCR plugins need a name, a model and an address"
        );
        for endpoint in manifest.endpoints.values() {
            let url = reqwest::Url::parse(endpoint).context("Invalid OCR address")?;
            ensure!(
                url.scheme() == "https"
                    && url.has_host()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none(),
                "OCR addresses must use HTTPS and have no credentials or query"
            );
        }
        Ok(manifest)
    }
}

fn label(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 120 && !text.chars().any(char::is_control)
}

/// What a plugin read in an answer. The fields are only claims until BillCraft finds each of
/// them in the text of its page.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reading {
    pub model: String,
    pub pages: Vec<Page>,
    pub fields: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    #[serde(rename = "page")]
    pub number: u32,
    pub text: String,
    #[serde(default)]
    pub blocks: Vec<Block>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Block {
    pub text: String,
    /// Left, top, right and bottom as shares of the page.
    pub region: Option<[f64; 4]>,
}

/// What a request should ask for.
#[derive(Default)]
pub struct Wanted<'a> {
    pub payment_fields: &'a [&'a str],
    pub invoice_fields: &'a [&'a str],
    pub detail_groups: Value,
}

pub struct Plugin {
    manifest: Manifest,
    module: Module,
}

const MISTRAL_ARCHIVE: &[u8] = include_bytes!("bundled/billcraft-mistral-ocr.zip");
static MISTRAL: LazyLock<Result<Plugin>> = LazyLock::new(|| Plugin::from_archive(MISTRAL_ARCHIVE));
/// Preparing the module takes a moment, and settings only need its addresses.
static MISTRAL_ADDRESSES: LazyLock<BTreeMap<String, String>> = LazyLock::new(|| {
    crate::plugin_store::wasm_archive::Package::included(MISTRAL_ARCHIVE)
        .and_then(|package| Manifest::parse(package.definition))
        .map(|manifest| manifest.endpoints)
        .unwrap_or_default()
});

pub fn mistral_addresses() -> &'static BTreeMap<String, String> {
    &MISTRAL_ADDRESSES
}

pub fn mistral_address(region: &str) -> Option<&'static str> {
    MISTRAL_ADDRESSES.get(region).map(String::as_str)
}

/// The included plugin for Mistral.
pub fn mistral() -> Result<&'static Plugin> {
    MISTRAL
        .as_ref()
        .map_err(|error| anyhow::anyhow!("The Mistral plugin is not available: {error:#}"))
}

impl Plugin {
    fn from_archive(archive: &[u8]) -> Result<Self> {
        let package = crate::plugin_store::wasm_archive::Package::included(archive)?;
        Self::new(package.definition, &package.module)
    }

    fn new(definition: Value, module: &[u8]) -> Result<Self> {
        use crate::supplier::wasm::{engine, signature};
        let manifest = Manifest::parse(definition)?;
        let engine: &Engine = engine()?;
        let module = Module::new(engine, module).context("Invalid OCR module")?;
        ensure!(
            module.imports().next().is_none(),
            "OCR plugins cannot import functions"
        );
        let function = |name, params, result| {
            let export = module.get_export(name);
            export.is_some_and(|export| signature(export, params, result))
        };
        ensure!(
            function("alloc", 1, ValType::I32)
                && function("invoke", 3, ValType::I64)
                && matches!(module.get_export("memory"), Some(ExternType::Memory(memory)) if !memory.is_64() && !memory.is_shared()),
            "The OCR module is missing required exports"
        );
        Ok(Self { manifest, module })
    }

    pub fn name(&self) -> &str {
        &self.manifest.name
    }

    #[cfg(test)]
    pub fn model(&self) -> &str {
        &self.manifest.model
    }

    pub fn endpoint(&self, name: &str) -> Result<&str> {
        let endpoint = self.manifest.endpoints.get(name).map(String::as_str);
        endpoint.with_context(|| format!("{} has no address for this region", self.name()))
    }

    /// The request without the PDF.
    pub fn prepare(&self, pages: u32, wanted: &Wanted) -> Result<Value> {
        let input = json!({
            "model": self.manifest.model,
            "pages": pages,
            "paymentFields": wanted.payment_fields,
            "invoiceFields": wanted.invoice_fields,
            "detailGroups": wanted.detail_groups,
            "qrLocations": super::qr::LOCATION_LIMIT,
        });
        let output = self.run(Operation::Prepare, &input)?;
        let mut output: Value = serde_json::from_slice(&output)?;
        let body = output["body"].take();
        ensure!(body.is_object(), "{} prepared no request", self.name());
        Ok(body)
    }

    pub fn read(&self, response: Value) -> Result<Reading> {
        #[derive(Serialize)]
        struct Answer<'a> {
            response: &'a Value,
        }
        let output = self.run(
            Operation::Read,
            &Answer {
                response: &response,
            },
        )?;
        let mut reading: Reading = serde_json::from_slice(&output)
            .map_err(|_| anyhow::anyhow!("{} returned an invalid result", self.name()))?;
        ensure!(
            label(&reading.model),
            "{} returned an invalid result",
            self.name()
        );
        let mut blocks = 0;
        for page in &mut reading.pages {
            blocks += page.blocks.len();
            if blocks > MAX_BLOCKS {
                page.blocks.clear();
            }
        }
        Ok(reading)
    }

    fn run(&self, operation: Operation, input: &impl Serialize) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        struct Failure {
            error: Option<Value>,
        }
        let failed = || anyhow::anyhow!("The {} plugin failed", self.name());
        // The details can contain parts of the document.
        let output = self
            .invoke(operation, &serde_json::to_vec(input)?)
            .map_err(|_| failed())?;
        let failure: Failure = serde_json::from_slice(&output).map_err(|_| failed())?;
        if let Some(error) = failure.error {
            let error = error.as_str().unwrap_or("Unknown error");
            let error: String = error
                .chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect();
            bail!("{}: {error}", self.name());
        }
        Ok(output)
    }

    fn invoke(&self, operation: Operation, input: &[u8]) -> Result<Vec<u8>> {
        ensure!(input.len() <= MAX_MESSAGE, "Input exceeds limit");
        let limits = StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY)
            .memories(1)
            .instances(1)
            .table_elements(1024)
            .build();
        let mut store = Store::new(self.module.engine(), limits);
        store.limiter(|limits| limits);
        store.set_fuel(BASE_FUEL + FUEL_PER_BYTE * input.len() as u64)?;
        store.set_epoch_deadline(MAX_TIME.as_millis() as u64 / crate::supplier::wasm::TICK_MS);
        let instance = Linker::new(self.module.engine()).instantiate(&mut store, &self.module)?;
        let alloc = instance.get_typed_func::<u32, u32>(&mut store, "alloc")?;
        let invoke = instance.get_typed_func::<(i32, u32, u32), u64>(&mut store, "invoke")?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .context("Missing memory")?;
        let ptr = alloc.call(&mut store, input.len() as u32)?;
        memory.write(&mut store, ptr as usize, input)?;
        let output = invoke.call(&mut store, (operation as i32, ptr, input.len() as u32))?;
        let (offset, size) = ((output >> 32) as usize, output as u32 as usize);
        ensure!(size <= MAX_MESSAGE, "Output exceeds limit");
        let bytes = memory
            .data(&store)
            .get(offset..offset.saturating_add(size))
            .context("Invalid output")?;
        Ok(bytes.to_vec())
    }
}

/// Puts the PDF into the request, which must have exactly one place for it.
pub fn insert_pdf(body: &mut Value, pdf: &[u8]) -> Result<()> {
    use base64::Engine as _;
    let mut places = Vec::new();
    find_pdf(body, &mut places);
    let [place] = places.as_mut_slice() else {
        bail!("The OCR request must contain the PDF once");
    };
    let pdf = base64::engine::general_purpose::STANDARD.encode(pdf);
    **place = json!(format!("data:application/pdf;base64,{pdf}"));
    Ok(())
}

fn find_pdf<'a>(value: &'a mut Value, places: &mut Vec<&'a mut Value>) {
    if value == PDF_DATA_URL {
        places.push(value);
        return;
    }
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| find_pdf(item, places)),
        Value::Object(fields) => fields
            .values_mut()
            .for_each(|field| find_pdf(field, places)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition() -> Value {
        let path = "ocr-plugins/manifests/billcraft-mistral-ocr.json";
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn the_included_plugin_uses_the_saved_model_and_addresses() -> Result<()> {
        let plugin = mistral()?;
        // The model is part of the identity of saved analyses.
        assert_eq!(plugin.model(), super::super::MODEL);
        assert_eq!(plugin.endpoint("eu")?, "https://api.eu.mistral.ai/v1/ocr");
        assert_eq!(plugin.endpoint("global")?, "https://api.mistral.ai/v1/ocr");
        assert!(plugin.endpoint("us").is_err());
        Ok(())
    }

    #[test]
    fn manifests_need_https_addresses_and_a_known_contract() {
        assert!(Manifest::parse(definition()).is_ok());
        for (key, value) in [
            ("contractVersion", json!(2)),
            ("kind", json!("exporter")),
            ("model", json!("")),
            ("endpoints", json!({})),
            ("endpoints", json!({"eu": "http://ocr.example"})),
            ("endpoints", json!({"eu": "https://key@ocr.example"})),
            ("endpoints", json!({"eu": "https://ocr.example?key=1"})),
        ] {
            let mut definition = definition();
            definition[key] = value;
            assert!(Manifest::parse(definition).is_err(), "{key}");
        }
    }

    #[test]
    fn a_module_cannot_import_functions_or_run_forever() -> Result<()> {
        let import = br#"(module (import "billcraft" "call" (func)))"#;
        assert!(Plugin::new(definition(), &wat::parse_bytes(import)?).is_err());
        let endless = br#"(module
            (memory (export "memory") 1)
            (func (export "alloc") (param i32) (result i32) i32.const 0)
            (func (export "invoke") (param i32 i32 i32) (result i64) (loop br 0) i64.const 0))"#;
        let plugin = Plugin::new(definition(), &wat::parse_bytes(endless)?)?;
        let error = plugin.read(json!({})).unwrap_err();
        assert_eq!(error.to_string(), "The Mistral plugin failed");
        Ok(())
    }

    #[test]
    fn unusable_answers_are_rejected_without_their_content() -> Result<()> {
        for response in [
            json!({"private": "text"}),
            json!({"document_annotation": "private", "pages": [], "model": "m"}),
            json!({"document_annotation": "{}", "pages": [{}], "model": "m"}),
            json!({"document_annotation": "{}", "pages": [], "model": "m".repeat(121)}),
        ] {
            let error = mistral()?.read(response).unwrap_err().to_string();
            assert!(
                error.starts_with("Mistral") && !error.contains("private"),
                "{error}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_large_answer_keeps_its_text_and_fields() -> Result<()> {
        let block = json!({"content": "", "top_left_x": 1, "top_left_y": 1,
            "bottom_right_x": 2, "bottom_right_y": 2});
        let page = |index| {
            json!({"index": index, "markdown": "Invoice", "dimensions": {"width": 3, "height": 3},
            "blocks": vec![block.clone(); 4_950]})
        };
        let pages: Vec<_> = (0..20).map(page).collect();
        let response = json!({"document_annotation": "{\"classification\":\"uncertain\"}",
            "pages": pages, "model": "m"});
        let reading = mistral()?.read(response)?;
        assert_eq!(reading.pages.len(), 20);
        assert_eq!(reading.pages[19].number, 20);
        assert_eq!(reading.pages[19].text, "Invoice");
        assert_eq!(reading.fields["classification"], "uncertain");
        // Positions are optional, so only those over the limit are missing.
        assert_eq!(reading.pages[0].blocks.len(), 4_950);
        assert!(reading.pages[19].blocks.is_empty());
        Ok(())
    }

    #[test]
    fn positions_that_are_no_numbers_are_left_out() -> Result<()> {
        let block = json!({"content": "Invoice", "top_left_x": 1, "top_left_y": 1,
            "bottom_right_x": 2, "bottom_right_y": 2});
        let reading = mistral()?.read(json!({"model": "m", "document_annotation": "{}",
            "pages": [{"index": 0, "markdown": "Invoice", "blocks": [block],
                "dimensions": {"width": 1e-310, "height": 10}}]}))?;
        assert_eq!(reading.pages[0].text, "Invoice");
        assert_eq!(reading.pages[0].blocks[0].region, None);
        Ok(())
    }

    #[test]
    fn blocks_that_are_not_a_list_are_ignored() -> Result<()> {
        for blocks in [
            json!({"a": [1]}),
            json!("x"),
            json!(1.5),
            json!(true),
            json!(null),
        ] {
            let reading = mistral()?.read(json!({"model": "m", "document_annotation": "{}",
                "pages": [{"index": 0, "markdown": "Invoice", "blocks": blocks}]}))?;
            assert_eq!(reading.pages[0].text, "Invoice");
            assert!(reading.pages[0].blocks.is_empty());
        }
        Ok(())
    }

    #[test]
    fn unusual_large_answers_stay_within_the_limits() -> Result<()> {
        let answer = |block: &str| {
            let blocks = vec![block; (8 << 20) / 20 / (block.len() + 1) - 20].join(",");
            let pages: Vec<_> = (0..20)
                .map(|index| format!(r#"{{"index":{index},"markdown":"x","blocks":[{blocks}]}}"#))
                .collect();
            let pages = pages.join(",");
            format!(r#"{{"model":"m","document_annotation":"{{}}","pages":[{pages}]}}"#)
        };
        for block in [
            r#"{"content":""}"#,
            r#"{"content":"","top_left_x":1e15,"top_left_y":1e15,"bottom_right_x":1e15,"bottom_right_y":1e15}"#,
        ] {
            let answer = answer(block);
            assert!((7 << 20..8 << 20).contains(&answer.len()));
            let reading = mistral()?.read(serde_json::from_str(&answer)?)?;
            assert_eq!(reading.pages.len(), 20);
            assert_eq!(reading.pages[19].text, "x");
        }
        Ok(())
    }

    #[test]
    fn the_pdf_is_inserted_exactly_once() -> Result<()> {
        let mut body = json!({"a": [PDF_DATA_URL], "b": "about {{pdfDataUrl}}"});
        insert_pdf(&mut body, b"%PDF-")?;
        assert_eq!(body["a"][0], "data:application/pdf;base64,JVBERi0=");
        assert_eq!(body["b"], "about {{pdfDataUrl}}");
        assert!(insert_pdf(&mut body, b"%PDF-").is_err());
        assert!(insert_pdf(&mut json!([PDF_DATA_URL, PDF_DATA_URL]), b"%PDF-").is_err());
        Ok(())
    }
}
