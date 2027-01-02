//! The published OCR packages for tests. `tests/fixtures/plugins/ocr` has copies of them.
use super::*;
use crate::payment::{key::SavedKey, layout, provider, Analysis, Setup};
use crate::plugin_store::wasm_archive::Package;

pub const MISTRAL: &str = "billcraft-mistral-ocr";
pub const AZURE: &str = "billcraft-azure-ocr";
pub const GOOGLE: &str = "billcraft-google-ocr";
pub const DOCLING: &str = "billcraft-docling-ocr";
pub const LOCAL: &str = "billcraft-local-ocr";

pub fn archive(id: &str) -> &'static [u8] {
    macro_rules! package {
        ($id:literal) => {
            include_bytes!(concat!("../../../tests/fixtures/plugins/ocr/", $id, ".zip"))
        };
    }
    match id {
        MISTRAL => package!("billcraft-mistral-ocr"),
        AZURE => package!("billcraft-azure-ocr"),
        GOOGLE => package!("billcraft-google-ocr"),
        DOCLING => package!("billcraft-docling-ocr"),
        LOCAL => include_bytes!("../bundled/billcraft-local-ocr.zip"),
        _ => panic!("No test archive for {id}"),
    }
}

pub fn entry(id: &str) -> PluginEntry {
    let package = Package::from_archive(archive(id)).unwrap();
    serde_json::from_value::<PluginEntry>(json!({
        "id": id, "name": id, "definition": package.definition, "updated_at": "2026-12-01T00:00:00Z",
    }))
    .map(|entry| PluginEntry {
        wasm_module: package.module.into(),
        ..entry
    })
    .unwrap()
}

/// Installs the packages of all four providers.
pub fn install(store: &crate::store::Store) {
    let entries = [MISTRAL, AZURE, GOOGLE, DOCLING].map(entry);
    store.update(|state| {
        entries
            .into_iter()
            .for_each(|entry| state.install_everywhere(entry))
    });
}

pub fn package(id: &str) -> Installed {
    read_entry(&entry(id)).unwrap()
}

/// The settings with their plugin. They can have the form from before the providers were plugins.
pub fn setup(settings: Value) -> Setup {
    let settings: Settings = serde_json::from_value(settings).unwrap();
    let plugins = [entry(&settings.plugin)];
    let mut setup = Setup::new(settings, &plugins);
    if setup.settings.approved_address.is_empty() {
        setup.settings.approved_address = setup.address().unwrap_or_default();
    }
    setup
}

/// A setup that sends its requests to a local service with this key.
pub fn setup_at(settings: Value, address: &str, key: &str) -> Setup {
    let mut setup = setup(settings);
    let mut plugin = setup.plugin.as_deref().unwrap().clone();
    let definition = &mut plugin.definition;
    let kind = &mut definition.key.as_mut().unwrap().kind;
    if *kind == KeyKind::GoogleServiceAccount {
        *kind = KeyKind::Bearer;
    }
    for value in definition.address.as_mut().unwrap().values.values_mut() {
        *value = address.to_owned();
    }
    for setting in &mut definition.settings {
        if setting.kind == SettingKind::Origin {
            setting.hosts.clear();
            setting.private_http = true;
            let value = address.to_owned();
            setup.settings.values.insert(setting.id.clone(), value);
        }
    }
    setup.plugin = Some(Arc::new(plugin));
    setup.settings.approved_address = setup.address().unwrap_or_default();
    setup.saved_key = SavedKey::Usable(key.to_owned());
    setup
}

pub fn answer(id: &str, settings: Value, response: &Value) -> Result<Answer> {
    package(id).load()?.read(&settings, response)
}

pub fn reading(id: &str, response: &Value) -> Result<Reading> {
    match answer(id, json!({}), response)? {
        Answer::Reading(reading) => Ok(reading),
        other => bail!("{other:?}"),
    }
}

/// Reads a recorded answer like a new one.
pub fn analyze(id: &str, response: &Value, pages: u32) -> Result<Analysis> {
    let reading = reading(id, response)?;
    if reading.fields.is_some() {
        return provider::interpret(&reading, pages);
    }
    layout::interpret(reading, pages)
}
