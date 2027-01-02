//! Runs OCR plugins. A plugin prepares a request and reads the answer. BillCraft adds the PDF and
//! the key, sends the request, and decides which of the recognized fields are supported by the
//! text. PLUGINS.md describes the contract.
use super::Settings;
use crate::model::PluginEntry;
use crate::plugin_store::package::OCR_PROVIDER;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use wasmtime::{Engine, ExternType, Linker, Module, Store, StoreLimitsBuilder, ValType};

/// The plugin puts one of these where the request needs the PDF.
const PDF_DATA_URL: &str = "{{pdfDataUrl}}";
const PDF_BASE64: &str = "{{pdfBase64}}";
/// The answer of a provider has at most 8 MiB, but numbers can get longer when they are rewritten.
const MAX_MESSAGE: usize = 64 << 20;
const MAX_MEMORY: usize = 256 << 20;
/// More blocks are only left out if they are just positions of text that BillCraft has anyway.
const MAX_BLOCKS: usize = 20_000;
const BASE_FUEL: u64 = 50_000_000;
const FUEL_PER_BYTE: u64 = 2_000;
const MAX_TIME: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
enum Operation {
    Prepare,
    Read,
}

/// The manifest. Later versions can add fields. The contract version changes if BillCraft must not
/// ignore one. The parts that decide where a key goes accept no unknown fields.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Definition {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub homepage: String,
    /// What people should know before they send documents to this provider.
    #[serde(default)]
    pub about: String,
    /// The provider recognizes invoice fields itself, so people can choose them.
    #[serde(default)]
    pub recognizes_fields: bool,
    #[serde(default)]
    pub settings: Vec<Setting>,
    /// BillCraft reads the PDF on this computer, and nothing is sent.
    #[serde(default)]
    pub local: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    address: Option<Address>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<Key>,
    #[serde(default)]
    limits: Vec<Limit>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Setting {
    pub id: String,
    label: String,
    #[serde(rename = "type")]
    kind: SettingKind,
    #[serde(default)]
    hint: String,
    #[serde(default)]
    default: String,
    #[serde(default)]
    optional: bool,
    /// Values and labels of a choice.
    #[serde(default)]
    options: Vec<(String, String)>,
    /// The hosts that an address can have. A `*.` at the start stands for one more name.
    #[serde(default)]
    hosts: Vec<String>,
    /// The address can use HTTP if it is in a local or private network.
    #[serde(default)]
    private_http: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum SettingKind {
    Choice,
    Text,
    Origin,
}

/// Where the requests go: to the address in a setting, or to one that belongs to its value.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Address {
    setting: String,
    #[serde(default)]
    values: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Key {
    #[serde(rename = "type")]
    pub kind: KeyKind,
    /// The header for the key.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub optional: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeyKind {
    Bearer,
    Header,
    GoogleServiceAccount,
}

/// What the provider accepts, so that BillCraft does not send documents in vain.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Limit {
    /// The limit is only for these settings.
    #[serde(default)]
    when: BTreeMap<String, String>,
    pages: Option<u32>,
    bytes: Option<usize>,
    message: String,
}

impl Definition {
    pub fn parse(definition: &Value) -> Result<Self> {
        let version = |name: &str| definition[name].as_u64();
        ensure!(
            definition["kind"] == OCR_PROVIDER
                && ["schemaVersion", "contractVersion", "wasmAbiVersion"]
                    .iter()
                    .all(|name| version(name) == Some(1)),
            "Unsupported OCR plugin version"
        );
        let result: Self =
            serde_json::from_value(definition.clone()).context("Invalid OCR plugin")?;
        result.validate()?;
        Ok(result)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            crate::plugin_store::package::valid_release_id(&self.id)
                && super::settings::plugin_of_place(&self.id) == self.id,
            "Invalid OCR plugin ID"
        );
        ensure!(label(&self.name), "OCR plugins need a name");
        ensure!(
            self.settings.len() <= 20 && self.limits.len() <= 20,
            "The OCR plugin has too many settings"
        );
        for (index, setting) in self.settings.iter().enumerate() {
            let earlier = &self.settings[..index];
            ensure!(
                identifier(&setting.id)
                    && label(&setting.label)
                    && earlier.iter().all(|other| other.id != setting.id),
                "Invalid setting in the OCR plugin"
            );
            let options = &setting.options;
            let valid = match setting.kind {
                SettingKind::Choice => {
                    !options.is_empty()
                        && options.len() <= 50
                        && options
                            .iter()
                            .all(|(value, text)| word(value) && label(text))
                }
                SettingKind::Origin => setting.hosts.iter().all(|host| !host.is_empty()),
                SettingKind::Text => true,
            };
            ensure!(valid, "Invalid setting {} in the OCR plugin", setting.id);
        }
        let (address, key) = match (&self.address, &self.key) {
            (Some(address), Some(key)) if !self.local => (address, key),
            (None, None) if self.local && !self.recognizes_fields => return Ok(()),
            _ => {
                anyhow::bail!("OCR plugins need an address and a key, or neither if they are local")
            }
        };
        let setting = self.setting(&address.setting);
        let setting = setting.context("The OCR plugin has no setting for its address")?;
        ensure!(
            !setting.optional,
            "The setting for the address of the OCR plugin cannot be optional"
        );
        if setting.kind == SettingKind::Origin {
            ensure!(
                address.values.is_empty(),
                "The address of the OCR plugin is a setting, so it cannot have others"
            );
        } else {
            let complete = setting.kind == SettingKind::Choice
                && setting
                    .options
                    .iter()
                    .all(|(value, _)| address.values.contains_key(value));
            ensure!(complete, "The OCR plugin needs an address for each choice");
        }
        for address in address.values.values() {
            let url = reqwest::Url::parse(address).context("Invalid OCR address")?;
            ensure!(
                url.scheme() == "https"
                    && url.has_host()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && !address.ends_with('/'),
                "OCR addresses must use HTTPS and have no credentials, query or slash at the end"
            );
        }
        let header = &key.name;
        ensure!(
            match key.kind {
                KeyKind::Header => {
                    reqwest::header::HeaderName::from_bytes(header.as_bytes()).is_ok()
                }
                _ => header.is_empty(),
            },
            "The key of the OCR plugin needs a header name exactly if it goes into one"
        );
        Ok(())
    }

    fn setting(&self, id: &str) -> Option<&Setting> {
        self.settings.iter().find(|setting| setting.id == id)
    }

    pub fn address(&self, settings: &Settings) -> Option<String> {
        let address = self.address.as_ref()?;
        let value = settings.value(&address.setting);
        if address.values.is_empty() {
            return origin(value);
        }
        address.values.get(value).cloned()
    }

    /// The addresses that do not depend on what a person enters, by the value of a setting.
    pub fn addresses(&self) -> BTreeMap<String, String> {
        let address = self.address.clone();
        address.map(|address| address.values).unwrap_or_default()
    }

    /// Returns the values of the known settings as they are saved.
    pub fn check_values(
        &self,
        values: &BTreeMap<String, String>,
        complete: bool,
    ) -> Result<BTreeMap<String, String>> {
        let mut result = BTreeMap::new();
        for setting in &self.settings {
            let value = values.get(&setting.id).map_or("", |value| value.trim());
            if value.is_empty() {
                ensure!(
                    !complete || setting.optional,
                    "Enter a value for {}",
                    setting.label
                );
                continue;
            }
            let value = setting.check(value)?;
            result.insert(setting.id.clone(), value);
        }
        Ok(result)
    }

    pub fn check_document(&self, settings: &Settings, pages: u32, bytes: usize) -> Result<()> {
        for limit in &self.limits {
            let applies = limit
                .when
                .iter()
                .all(|(setting, value)| settings.value(setting) == value);
            ensure!(
                !applies
                    || limit.pages.is_none_or(|most| pages <= most)
                        && limit.bytes.is_none_or(|most| bytes <= most),
                "{}",
                printable(&limit.message)
            );
        }
        Ok(())
    }
}

impl Setting {
    fn check(&self, value: &str) -> Result<String> {
        let label = &self.label;
        match self.kind {
            SettingKind::Choice => ensure!(
                self.options.iter().any(|(option, _)| option == value),
                "Choose one of the options for {label}"
            ),
            // These values can become part of an address.
            SettingKind::Text => ensure!(
                word(value),
                "{label} can only have letters, digits, dots, hyphens and underscores"
            ),
            SettingKind::Origin => return self.check_origin(value),
        }
        Ok(value.to_owned())
    }

    fn check_origin(&self, value: &str) -> Result<String> {
        let label = &self.label;
        let url = origin(value).and_then(|value| reqwest::Url::parse(&value).ok());
        let url = url.with_context(|| {
            format!("{label}: enter the address of a server without a path, query or credentials")
        })?;
        ensure!(
            url.scheme() == "https" || self.private_http && private(&url),
            if self.private_http {
                format!("{label}: use HTTPS, or HTTP on localhost or in a private network")
            } else {
                format!("{label}: use HTTPS")
            }
        );
        let host = url.host_str().unwrap_or_default();
        let matches = |allowed: &String| match allowed.strip_prefix('*') {
            Some(end) => host.strip_suffix(end).is_some_and(identifier),
            None => host == allowed,
        };
        ensure!(
            self.hosts.is_empty() || url.port().is_none() && self.hosts.iter().any(matches),
            "{label}: use an address with {}",
            self.hosts.join(" or ")
        );
        Ok(url.as_str().trim_end_matches('/').to_owned())
    }
}

/// The address of a server in its usual form, if it has nothing else.
pub fn origin(value: &str) -> Option<String> {
    let url = reqwest::Url::parse(value).ok()?;
    let plain = matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && ["", "/"].contains(&url.path());
    plain.then(|| url.as_str().trim_end_matches('/').to_owned())
}

/// Whether HTTP is acceptable: only in the network of the person, or where the server allows it.
fn private(url: &reqwest::Url) -> bool {
    let host = url.host_str().unwrap_or("");
    let local = host == "localhost"
        || host == "host.docker.internal"
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| match ip {
                std::net::IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
                std::net::IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
            });
    let allowed = || {
        let origins = std::env::var("BC_DOCLING_HTTP_ORIGINS").unwrap_or_default();
        let origin = url.origin().ascii_serialization();
        origins.split(',').any(|allowed| allowed.trim() == origin)
    };
    local || allowed()
}

fn label(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 120 && !text.chars().any(char::is_control)
}

fn identifier(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
}

fn word(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && ![".", ".."].contains(&text)
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

/// A message of a plugin as BillCraft shows it.
pub(super) fn printable(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(200).collect()
}

/// The request without the PDF and the key.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// Follows the address.
    #[serde(default)]
    pub path: String,
    /// JSON with the place for the PDF, or else a form with the PDF as a file.
    pub body: Option<Value>,
    #[serde(default)]
    pub form: Vec<(String, String)>,
    pub file: Option<String>,
    /// Something to look up before the PDF is sent.
    pub check: Option<Check>,
    /// The provider only accepts the request, and has the result later.
    pub operation: Option<Pending>,
    /// Where the body says which fields it asks for.
    #[serde(default)]
    pub schema: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub path: String,
    pub expect: serde_json::Map<String, Value>,
    pub message: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pending {
    /// The header with the address of the result.
    pub header: String,
    /// This address starts with this path and has this query.
    pub path: String,
    #[serde(default)]
    pub query: String,
}

/// What a plugin read in an answer.
#[derive(Debug)]
pub enum Answer {
    Reading(Reading),
    Pending,
    Failed(String),
}

/// The fields are only claims until BillCraft finds each of them in the text of its page.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reading {
    pub model: String,
    pub pages: Vec<Page>,
    /// The values that the provider recognized. Without them, BillCraft looks for printed labels.
    #[serde(default)]
    pub fields: Option<Value>,
    #[serde(default)]
    pub uncertain: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    #[serde(rename = "page")]
    pub number: u32,
    #[serde(default)]
    pub text: String,
    /// In reading order.
    #[serde(default)]
    pub blocks: Vec<Block>,
}

/// A line of text, a table, or a break where something is missing.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Block {
    pub text: String,
    /// Left, top, right and bottom as shares of the page.
    pub region: Option<[f64; 4]>,
    pub table: Option<Table>,
    #[serde(rename = "break")]
    pub missing: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    /// The cells of each row from left to right.
    pub rows: Vec<Vec<Cell>>,
    pub region: Option<[f64; 4]>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cell {
    pub text: Option<String>,
    pub column: Option<u64>,
    /// The cell covers several rows or columns.
    #[serde(default)]
    pub spans: bool,
    pub region: Option<[f64; 4]>,
}

/// What a request should ask for.
#[derive(Default)]
pub struct Wanted<'a> {
    pub payment_fields: &'a [&'a str],
    pub invoice_fields: &'a [&'a str],
    pub detail_groups: Value,
}

/// An installed OCR plugin. Its module is only prepared when it is needed.
#[derive(Clone)]
pub struct Installed {
    pub definition: Definition,
    digest: String,
    module: Arc<Vec<u8>>,
}

impl std::fmt::Debug for Installed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.definition.id, self.definition.version)
    }
}

impl PartialEq for Installed {
    fn eq(&self, other: &Self) -> bool {
        self.definition == other.definition && self.digest == other.digest
    }
}

fn read_entry(entry: &PluginEntry) -> Option<Installed> {
    if entry.definition["kind"] != OCR_PROVIDER {
        return None;
    }
    let digest = crate::plugin_store::wasm_archive::manifest_digest(&entry.definition).ok()?;
    Some(Installed {
        definition: Definition::parse(&entry.definition).ok()?,
        digest: digest.to_owned(),
        module: entry.wasm_module.clone(),
    })
}

/// The plugins that are part of BillCraft.
static INCLUDED: LazyLock<Vec<Installed>> = LazyLock::new(|| {
    let entries = crate::plugin_store::included::entries().unwrap_or_default();
    entries.iter().filter_map(read_entry).collect()
});

/// `plugins` are those of one organization.
pub fn installed<'a>(
    plugins: impl IntoIterator<Item = &'a PluginEntry>,
    id: &str,
) -> Option<Installed> {
    if let Some(included) = INCLUDED.iter().find(|plugin| plugin.definition.id == id) {
        return Some(included.clone());
    }
    let mut plugins = plugins.into_iter();
    let entry = plugins
        .find(|entry| entry.definition["kind"] == OCR_PROVIDER && entry.definition["id"] == id)?;
    read_entry(entry)
}

pub fn all<'a>(plugins: impl IntoIterator<Item = &'a PluginEntry>) -> Vec<Installed> {
    let added = plugins.into_iter().filter_map(read_entry);
    let mut all = INCLUDED.clone();
    all.extend(added.filter(|plugin| {
        INCLUDED
            .iter()
            .all(|included| included.definition.id != plugin.definition.id)
    }));
    all
}

/// Preparing a module takes a moment, so the last few are kept.
static MODULES: Mutex<Vec<(String, Module)>> = Mutex::new(Vec::new());

impl Installed {
    /// This can take a moment, so it must not run in an async task.
    pub fn load(&self) -> Result<Plugin> {
        let cached = {
            let modules = MODULES.lock().unwrap_or_else(|error| error.into_inner());
            let mut modules = modules.iter();
            let found = modules.find(|(digest, _)| *digest == self.digest);
            found.map(|(_, module)| module.clone())
        };
        let module = match cached {
            Some(module) => module,
            None => {
                crate::plugin_store::wasm_archive::verify_module(&self.module, &self.digest)?;
                let module = compile(&self.module)?;
                let mut modules = MODULES.lock().unwrap_or_else(|error| error.into_inner());
                if modules.len() >= 8 {
                    modules.remove(0);
                }
                modules.push((self.digest.clone(), module.clone()));
                module
            }
        };
        Ok(Plugin {
            name: self.definition.name.clone(),
            module,
        })
    }
}

/// Checks a package before it is installed.
pub fn check(definition: &Value, module: &[u8]) -> Result<()> {
    Definition::parse(definition)?;
    compile(module).map(|_| ())
}

fn compile(module: &[u8]) -> Result<Module> {
    use crate::supplier::wasm::{engine, signature};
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
    Ok(module)
}

pub struct Plugin {
    pub name: String,
    module: Module,
}

impl Plugin {
    pub fn prepare(&self, pages: u32, settings: &Value, wanted: &Wanted) -> Result<Request> {
        let input = json!({
            "pages": pages,
            "settings": settings,
            "paymentFields": wanted.payment_fields,
            "invoiceFields": wanted.invoice_fields,
            "detailGroups": wanted.detail_groups,
            "qrLocations": super::qr::LOCATION_LIMIT,
        });
        let output = self.run(Operation::Prepare, &input)?;
        let request: Request = serde_json::from_slice(&output)
            .map_err(|_| anyhow::anyhow!("{} prepared no valid request", self.name))?;
        let form = request.file.is_some() && request.body.is_none();
        let json = request.file.is_none()
            && request.form.is_empty()
            && request.body.as_ref().is_some_and(Value::is_object);
        ensure!(form || json, "{} prepared no valid request", self.name);
        Ok(request)
    }

    pub fn read(&self, settings: &Value, response: &Value) -> Result<Answer> {
        #[derive(Serialize)]
        struct Input<'a> {
            settings: &'a Value,
            response: &'a Value,
        }
        #[derive(Deserialize)]
        struct State {
            #[serde(default)]
            pending: bool,
            failed: Option<String>,
        }
        let output = self.run(Operation::Read, &Input { settings, response })?;
        let invalid = || anyhow::anyhow!("{} returned an invalid result", self.name);
        let state: State = serde_json::from_slice(&output).map_err(|_| invalid())?;
        if let Some(message) = state.failed {
            return Ok(Answer::Failed(printable(&message)));
        }
        if state.pending {
            return Ok(Answer::Pending);
        }
        let mut reading: Reading = serde_json::from_slice(&output).map_err(|_| invalid())?;
        let model = &reading.model;
        ensure!(
            !model.trim().is_empty() && model.len() <= 300 && !model.chars().any(char::is_control),
            invalid()
        );
        if reading.fields.is_some() {
            let mut blocks = 0;
            for page in &mut reading.pages {
                blocks += page.blocks.len();
                if blocks > MAX_BLOCKS {
                    page.blocks.clear();
                }
            }
        }
        Ok(Answer::Reading(reading))
    }

    fn run(&self, operation: Operation, input: &impl Serialize) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        struct Failure {
            error: Option<Value>,
        }
        let failed = || anyhow::anyhow!("The {} plugin failed", self.name);
        // The details can contain parts of the document.
        let output = self
            .invoke(operation, &serde_json::to_vec(input)?)
            .map_err(|_| failed())?;
        let failure: Failure = serde_json::from_slice(&output).map_err(|_| failed())?;
        if let Some(error) = failure.error {
            let error = error.as_str().unwrap_or("Unknown error");
            bail!("{}: {}", self.name, printable(error));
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
    **place = if **place == PDF_DATA_URL {
        json!(format!("data:application/pdf;base64,{pdf}"))
    } else {
        json!(pdf)
    };
    Ok(())
}

fn find_pdf<'a>(value: &'a mut Value, places: &mut Vec<&'a mut Value>) {
    if value == PDF_DATA_URL || value == PDF_BASE64 {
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
pub mod testing;

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    fn definition(id: &str) -> Value {
        entry(id).definition
    }

    #[test]
    fn the_former_providers_keep_their_addresses() {
        for (id, setting, value, address) in [
            (MISTRAL, "region", "eu", "https://api.eu.mistral.ai/v1/ocr"),
            (MISTRAL, "region", "global", "https://api.mistral.ai/v1/ocr"),
            (
                GOOGLE,
                "region",
                "us",
                "https://us-documentai.googleapis.com",
            ),
            (
                AZURE,
                "endpoint",
                "https://TEST.cognitiveservices.azure.com/",
                "https://test.cognitiveservices.azure.com",
            ),
            (
                DOCLING,
                "endpoint",
                "http://localhost:5001/",
                "http://localhost:5001",
            ),
        ] {
            let mut settings = Settings {
                enabled: true,
                plugin: id.into(),
                values: BTreeMap::from([(setting.into(), value.into())]),
                ..Default::default()
            };
            let used = package(id).definition.address(&settings);
            assert_eq!(used.as_deref(), Some(address));
            // Approved at the first start, when no plugin is installed yet.
            assert!(settings.approve_existing());
            assert_eq!(settings.approved_address, address);
        }
    }

    #[test]
    fn manifests_need_https_addresses_and_a_known_contract() {
        assert!(Definition::parse(&definition(MISTRAL)).is_ok());
        for (path, value) in [
            ("/contractVersion", json!(2)),
            ("/kind", json!("exporter")),
            ("/name", json!("")),
            ("/id", json!("mistral")),
            ("/address/setting", json!("other")),
            ("/address/values", json!({})),
            ("/address/values/eu", json!("http://ocr.example")),
            ("/address/values/eu", json!("https://key@ocr.example")),
            ("/address/values/eu", json!("https://ocr.example?key=1")),
            ("/address/values/eu", json!("https://ocr.example/")),
            ("/key", json!({"type": "header"})),
            ("/key", json!({"type": "bearer", "name": "X-Key"})),
            ("/key", json!({"type": "bearer", "extra": true})),
            ("/settings/0/options", json!([])),
            ("/settings/0/optional", json!(true)),
            ("/key", Value::Null),
            ("/address", Value::Null),
        ] {
            let mut definition = definition(MISTRAL);
            let (parent, name) = path.rsplit_once('/').unwrap();
            let target = definition.pointer_mut(parent).unwrap();
            match name.parse::<usize>() {
                Ok(index) => target[index] = value.clone(),
                Err(_) => target[name] = value.clone(),
            }
            assert!(Definition::parse(&definition).is_err(), "{path} {value}");
        }
    }

    #[test]
    fn settings_only_accept_values_that_the_manifest_allows() {
        let check = |id: &str, setting: &str, value: &str| {
            let values = BTreeMap::from([(setting.to_owned(), value.to_owned())]);
            package(id).definition.check_values(&values, false)
        };
        let azure = "https://test.cognitiveservices.azure.com";
        assert_eq!(
            check(AZURE, "endpoint", &format!("{azure}/")).unwrap()["endpoint"],
            azure
        );
        for value in [
            "http://test.cognitiveservices.azure.com",
            "https://test.cognitiveservices.azure.com.evil.invalid",
            "https://a.b.cognitiveservices.azure.com",
            "https://cognitiveservices.azure.com",
            "https://test.cognitiveservices.azure.com:444",
            "https://test.cognitiveservices.azure.com/path",
            "https://user:pass@test.cognitiveservices.azure.com",
        ] {
            assert!(check(AZURE, "endpoint", value).is_err(), "{value}");
        }
        for value in [
            "http://public.example.com",
            "https://key:secret@example.com",
            "https://example.com?token=secret",
            "ftp://localhost",
        ] {
            assert!(check(DOCLING, "endpoint", value).is_err(), "{value}");
        }
        for value in [
            "http://localhost:5001",
            "http://192.168.1.5:5001",
            "http://[::1]:5001",
            "https://docling.example.com",
        ] {
            assert!(check(DOCLING, "endpoint", value).is_ok(), "{value}");
        }
        assert!(check(GOOGLE, "version", "pretrained-ocr-v2.1-2024-08-07").is_ok());
        for value in [".", "..", "../v1", "v1?secret", "v1/other"] {
            assert!(check(GOOGLE, "version", value).is_err(), "{value}");
        }
        assert!(check(MISTRAL, "region", "us").is_err());
        // Settings that the plugin does not know are not kept.
        assert!(check(MISTRAL, "endpoint", "x").unwrap().is_empty());
        let complete = |id| package(id).definition.check_values(&BTreeMap::new(), true);
        assert!(complete(DOCLING).is_err());
    }

    #[test]
    fn a_module_cannot_import_functions_or_run_forever() -> Result<()> {
        let import = br#"(module (import "billcraft" "call" (func)))"#;
        assert!(compile(&wat::parse_bytes(import)?).is_err());
        let endless = br#"(module
            (memory (export "memory") 1)
            (func (export "alloc") (param i32) (result i32) i32.const 0)
            (func (export "invoke") (param i32 i32 i32) (result i64) (loop br 0) i64.const 0))"#;
        let plugin = Plugin {
            name: "Endless".into(),
            module: compile(&wat::parse_bytes(endless)?)?,
        };
        let error = plugin.read(&json!({}), &json!({})).unwrap_err();
        assert_eq!(error.to_string(), "The Endless plugin failed");
        Ok(())
    }

    #[test]
    fn unusable_answers_are_rejected_without_their_content() -> Result<()> {
        for response in [
            json!({"private": "text"}),
            json!({"document_annotation": "private", "pages": [], "model": "m"}),
            json!({"document_annotation": "{}", "pages": [{}], "model": "m"}),
            json!({"document_annotation": "{}", "pages": [], "model": "m".repeat(301)}),
        ] {
            let error = reading(MISTRAL, &response).unwrap_err().to_string();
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
        let reading = reading(MISTRAL, &response)?;
        assert_eq!(reading.pages.len(), 20);
        assert_eq!(reading.pages[19].number, 20);
        assert_eq!(reading.pages[19].text, "Invoice");
        assert_eq!(reading.fields.unwrap()["classification"], "uncertain");
        // Positions are optional, so only those over the limit are missing.
        assert_eq!(reading.pages[0].blocks.len(), 4_950);
        assert!(reading.pages[19].blocks.is_empty());
        Ok(())
    }

    #[test]
    fn positions_that_are_no_numbers_are_left_out() -> Result<()> {
        let block = json!({"content": "Invoice", "top_left_x": 1, "top_left_y": 1,
            "bottom_right_x": 2, "bottom_right_y": 2});
        let reading = reading(
            MISTRAL,
            &json!({"model": "m", "document_annotation": "{}",
            "pages": [{"index": 0, "markdown": "Invoice", "blocks": [block],
                "dimensions": {"width": 1e-310, "height": 10}}]}),
        )?;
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
            let reading = reading(
                MISTRAL,
                &json!({"model": "m", "document_annotation": "{}",
                "pages": [{"index": 0, "markdown": "Invoice", "blocks": blocks}]}),
            )?;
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
            let reading = reading(MISTRAL, &serde_json::from_str(&answer)?)?;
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
        let mut encoded = json!({"a": PDF_BASE64});
        insert_pdf(&mut encoded, b"%PDF-")?;
        assert_eq!(encoded["a"], "JVBERi0=");
        assert!(insert_pdf(&mut body, b"%PDF-").is_err());
        assert!(insert_pdf(&mut json!([PDF_DATA_URL, PDF_DATA_URL]), b"%PDF-").is_err());
        Ok(())
    }
}
