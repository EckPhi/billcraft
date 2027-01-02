//! The OCR plugin that an organization chose, with its settings. They stay while the plugin is not
//! installed, so everything that must not change then does not depend on its manifest.
use super::{key::SavedKey, mistral_template, plugin, MODEL, VERSION};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The providers that were part of BillCraft before they became plugins. Only they can use a key
/// from the environment, and their saved analyses have an identity of their own.
struct Former {
    plugin: &'static str,
    /// The name in earlier settings, and the place of a saved key.
    name: &'static str,
    variables: &'static str,
    default_variable: &'static str,
    settings: &'static [&'static str],
}

const FORMER: [Former; 4] = [
    Former {
        plugin: "billcraft-mistral-ocr",
        name: "mistral",
        variables: "BC_MISTRAL_",
        default_variable: "BC_MISTRAL_API_KEY",
        settings: &["region"],
    },
    Former {
        plugin: "billcraft-azure-ocr",
        name: "azure",
        variables: "BC_AZURE_",
        default_variable: "BC_AZURE_DOCUMENT_KEY",
        settings: &["endpoint", "tier"],
    },
    Former {
        plugin: "billcraft-google-ocr",
        name: "google",
        variables: "BC_GOOGLE_",
        default_variable: "BC_GOOGLE_DOCUMENT_CREDENTIALS",
        settings: &["region", "project", "processor", "version"],
    },
    Former {
        plugin: "billcraft-docling-ocr",
        name: "docling",
        variables: "BC_DOCLING_",
        default_variable: "",
        settings: &["endpoint", "version", "preset"],
    },
];

fn former(plugin: &str) -> Option<&'static Former> {
    FORMER.iter().find(|former| former.plugin == plugin)
}

/// The place of the saved key of this plugin.
pub fn key_place(plugin: &str) -> &str {
    former(plugin).map_or(plugin, |former| former.name)
}

/// The plugin that uses this place.
pub fn plugin_of_place(place: &str) -> &str {
    let former = FORMER.iter().find(|former| former.name == place);
    former.map_or(place, |former| former.plugin)
}

/// The variable to suggest for the key, if this plugin can use one.
pub fn default_variable(plugin: &str) -> Option<&'static str> {
    former(plugin).map(|former| former.default_variable)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "Stored")]
pub struct Settings {
    pub enabled: bool,
    /// The package ID.
    pub plugin: String,
    /// The settings that the plugin defines, without empty ones.
    pub values: BTreeMap<String, String>,
    /// Environment reference only; never serialized credential contents.
    pub key_env: String,
    pub monthly_page_limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template: Option<Vec<String>>,
    /// The address that a person allowed. Another one needs a new approval, for example after an
    /// update. BillCraft sets this, never a client.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub approved_address: String,
    /// The saved key was deleted together with the plugin. PDFs wait until there is another one.
    /// BillCraft sets this, never a client.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub key_removed: bool,
}

/// Settings as they are now or were before the providers became plugins.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
#[derive(Default)]
struct Stored {
    enabled: bool,
    plugin: Option<String>,
    values: BTreeMap<String, String>,
    key_env: String,
    monthly_page_limit: Option<u32>,
    #[serde(alias = "mistral_template")]
    template: Option<Vec<String>>,
    approved_address: String,
    key_removed: bool,
    provider: FormerName,
    region: String,
    azure_endpoint: String,
    azure_tier: String,
    google_project: String,
    google_processor: String,
    google_version: String,
    docling_endpoint: String,
    docling_version: String,
    docling_preset: String,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FormerName {
    #[default]
    Mistral,
    Azure,
    Google,
    Docling,
}

impl From<Stored> for Settings {
    fn from(stored: Stored) -> Self {
        let (plugin, values) = match stored.plugin {
            Some(plugin) => (plugin, stored.values),
            None => {
                let former = &FORMER[stored.provider as usize];
                let values = match stored.provider {
                    FormerName::Mistral => vec![stored.region],
                    // Without a tier, the limits of the free one applied.
                    FormerName::Azure if stored.azure_tier.is_empty() => {
                        vec![stored.azure_endpoint, "f0".into()]
                    }
                    FormerName::Azure => vec![stored.azure_endpoint, stored.azure_tier],
                    FormerName::Google => vec![
                        stored.region,
                        stored.google_project,
                        stored.google_processor,
                        stored.google_version,
                    ],
                    FormerName::Docling => vec![
                        stored.docling_endpoint,
                        stored.docling_version,
                        stored.docling_preset,
                    ],
                };
                let names = former.settings.iter().map(|name| name.to_string());
                (former.plugin.into(), names.zip(values).collect())
            }
        };
        let mut values: BTreeMap<_, _> = values;
        values.retain(|_, value| !value.is_empty());
        Self {
            enabled: stored.enabled,
            plugin,
            values,
            key_env: stored.key_env,
            monthly_page_limit: stored.monthly_page_limit,
            template: stored.template,
            approved_address: stored.approved_address,
            key_removed: stored.key_removed,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Stored::default().into()
    }
}

impl Settings {
    pub fn value(&self, name: &str) -> &str {
        self.values.get(name).map_or("", String::as_str)
    }

    /// Allows the address of settings from before addresses were approved. Only the former
    /// providers can have such settings, and their plugins may not be installed yet.
    pub fn approve_existing(&mut self) -> bool {
        if !self.enabled || !self.approved_address.is_empty() {
            return false;
        }
        let region = self.value("region");
        self.approved_address = match former(&self.plugin).map(|former| former.name) {
            Some("mistral") if region == "eu" => "https://api.eu.mistral.ai/v1/ocr".into(),
            Some("mistral") if region == "global" => "https://api.mistral.ai/v1/ocr".into(),
            Some("google") if !region.is_empty() => {
                format!("https://{region}-documentai.googleapis.com")
            }
            Some("azure" | "docling") => plugin::origin(self.value("endpoint")).unwrap_or_default(),
            _ => return false,
        };
        !self.approved_address.is_empty()
    }

    /// Identifies the analyses that these settings lead to. It must stay the same for unchanged
    /// settings. Otherwise, BillCraft would send every PDF again.
    pub fn fingerprint(&self) -> String {
        let selected = self.template.as_deref();
        let fields = selected.map(|fields| mistral_template::extraction_fields(Some(fields)));
        let fields = fields.filter(|fields| *fields != mistral_template::extraction_fields(None));
        let value = |name| self.value(name);
        let trimmed = |name| self.value(name).trim_end_matches('/');
        let key = &self.key_env;
        let (model, identity) = match former(&self.plugin).map(|former| former.name) {
            Some("mistral") if fields.is_none() => {
                return format!("{VERSION}:{MODEL}:{}:{key}", value("region"));
            }
            Some("mistral") => (
                MODEL.into(),
                json!([value("region"), key, "detailed-v1", fields]),
            ),
            Some("azure") => {
                let tier = Some(value("tier")).filter(|tier| !tier.is_empty());
                let identity = json!([
                    trimmed("endpoint").to_lowercase(),
                    key,
                    tier.unwrap_or("f0")
                ]);
                ("azure:prebuilt-layout:2024-11-30".into(), identity)
            }
            Some("google") => {
                let version = Some(value("version")).filter(|version| !version.is_empty());
                let model = version.unwrap_or("deployed-version");
                let identity = json!([
                    value("region"),
                    key,
                    value("project"),
                    value("processor"),
                    value("version")
                ]);
                (format!("google:document-ocr:{model}"), identity)
            }
            Some("docling") => {
                let (version, preset) = (value("version"), value("preset"));
                let identity = json!([trimmed("endpoint"), version, preset, key]);
                (format!("docling:{version}:{preset}"), identity)
            }
            _ => (
                format!("plugin:{}", self.plugin),
                json!([self.values, fields]),
            ),
        };
        let data = serde_json::to_vec(&identity).expect("serializable settings");
        format!(
            "{VERSION}:{model}:{}",
            crate::store::hex(&Sha256::digest(data))
        )
    }
}

/// The settings with what they refer to. Nothing here is stored with them.
#[derive(Clone, Debug)]
pub struct Setup {
    pub settings: Settings,
    pub plugin: Option<Arc<plugin::Installed>>,
    pub saved_key: SavedKey,
}

impl Setup {
    /// `plugins` are those of the organization with these settings.
    pub fn new<'a>(
        settings: Settings,
        plugins: impl IntoIterator<Item = &'a crate::model::PluginEntry>,
    ) -> Self {
        Self {
            plugin: plugin::installed(plugins, &settings.plugin).map(Arc::new),
            settings,
            saved_key: SavedKey::None,
        }
    }

    pub fn installed(&self) -> Result<&plugin::Installed> {
        self.plugin.as_deref().with_context(|| {
            format!(
                "The plugin {} for text recognition is not installed",
                self.settings.plugin
            )
        })
    }

    /// Text recognition is on, but it needs a plugin that is not installed.
    pub fn plugin_missing(&self) -> bool {
        self.settings.enabled && self.plugin.is_none()
    }

    /// Text recognition is on, but a person first has to install the plugin again, approve its
    /// address, complete its settings or enter the key. PDFs wait for that.
    pub fn waits(&self) -> bool {
        let key_lost = self.settings.key_removed || self.saved_key == SavedKey::Unusable;
        self.settings.enabled && (self.validate().is_err() || key_lost && self.key().is_none())
    }

    /// Where the provider gets the PDF and the key.
    pub fn address(&self) -> Option<String> {
        self.plugin.as_ref()?.definition.address(&self.settings)
    }

    /// Whether the plugin is installed and needs an address.
    fn sends(&self) -> bool {
        let plugin = self.plugin.as_ref();
        plugin.is_some_and(|plugin| !plugin.definition.local)
    }

    pub fn approval_required(&self) -> bool {
        self.settings.enabled
            && self.sends()
            && self.address().as_ref() != Some(&self.settings.approved_address)
    }

    /// Checks the values, and that none is missing if text recognition is on.
    pub fn check(&mut self) -> Result<()> {
        let definition = &self.installed()?.definition;
        let mut values = definition.check_values(&self.settings.values, self.settings.enabled)?;
        std::mem::swap(&mut self.settings.values, &mut values);
        ensure!(
            !self.settings.enabled || !self.sends() || self.address().is_some(),
            "Enter the address of the provider"
        );
        let settings = &mut self.settings;
        if settings.key_env.is_empty() && settings.enabled {
            settings.key_env = default_variable(&settings.plugin).unwrap_or("").into();
        }
        match former(&settings.plugin) {
            _ if settings.key_env.is_empty() => {}
            None => anyhow::bail!("This plugin cannot use a key from an environment variable"),
            Some(Former { variables, .. }) => ensure!(
                settings.key_env.starts_with(variables)
                    && settings.key_env.len() <= 120
                    && settings
                        .key_env
                        .bytes()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_'),
                "Credential reference must be an environment variable beginning {variables}"
            ),
        }
        if let Some(fields) = &settings.template {
            mistral_template::validate(fields)?;
        }
        Ok(())
    }

    /// Whether BillCraft can send requests with these settings.
    pub fn validate(&self) -> Result<()> {
        self.installed()?;
        ensure!(
            !self.approval_required(),
            "The address of the OCR provider is not approved. Approve it under Settings → Plugins"
        );
        self.clone().check()
    }

    /// Whether the server needs a key. Without one, it gets no key.
    pub fn needs_key(&self) -> bool {
        let optional = self
            .plugin
            .as_ref()
            .is_some_and(|plugin| match &plugin.definition.key {
                Some(key) => key.optional,
                None => true,
            });
        !optional || self.saved_key != SavedKey::None || !self.settings.key_env.is_empty()
    }

    pub fn credentials_configured(&self) -> bool {
        self.validate().is_ok() && (!self.needs_key() || self.key().is_some())
    }

    pub fn key(&self) -> Option<String> {
        self.validate().ok()?;
        match &self.saved_key {
            SavedKey::Usable(key) => return Some(key.clone()),
            SavedKey::Unusable => return None,
            SavedKey::None => {}
        }
        let settings = &self.settings;
        let allowed = former(&settings.plugin)?;
        if !settings.key_env.starts_with(allowed.variables)
            || allowed.name == "docling" && !self.variable_is_for_address()
        {
            return None;
        }
        std::env::var(&settings.key_env)
            .ok()
            .filter(|s| !s.trim().is_empty() && s.len() <= 1 << 20)
    }

    /// Docling's address comes from the settings, which can be imported. So the server says where
    /// its key may go. A saved key has its own address.
    fn variable_is_for_address(&self) -> bool {
        let allowed = std::env::var(format!("{}_ORIGIN", self.settings.key_env)).ok();
        let allowed = allowed.and_then(|address| plugin::origin(&address));
        allowed.is_some() && allowed == self.address()
    }

    /// The values as the plugin gets them.
    pub fn values(&self) -> Value {
        json!(self.settings.values)
    }
}
