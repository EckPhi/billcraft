//! Encryption of saved credentials. The memory holds them as entered. Everything that reaches the
//! database is encrypted with a key that is not in the data folder.
//!
//! Without a key, credentials are stored as they are. Once a key was used, BillCraft never stores
//! one unencrypted again, and it keeps values that it cannot decrypt until they are replaced.
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305, XNonce,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

pub const FILE_VARIABLE: &str = "BC_SECRET_KEY_FILE";
/// Where the saved state has its encrypted values, by place. They are not in the settings, which
/// can contain any JSON.
const SEALED: &str = "sealed_credentials";
const NONCE: usize = 24;

struct Key {
    id: String,
    cipher: XChaCha20Poly1305,
}

impl Key {
    fn new(bytes: &[u8; 32]) -> Self {
        let mut hash = Sha256::new();
        hash.update(b"billcraft credential key id");
        hash.update(bytes);
        Self {
            id: crate::store::hex(&hash.finalize())[..16].into(),
            cipher: XChaCha20Poly1305::new(&(*bytes).into()),
        }
    }

    fn parse(line: &str) -> Result<Self> {
        ensure!(
            line.len() == 64 && line.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "A key must have 64 hexadecimal digits, as `openssl rand -hex 32` creates them"
        );
        let mut bytes = [0; 32];
        for (byte, pair) in bytes.iter_mut().zip(line.as_bytes().chunks(2)) {
            *byte = u8::from_str_radix(std::str::from_utf8(pair)?, 16)?;
        }
        Ok(Self::new(&bytes))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    File,
    Keychain,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Keychain => "keychain",
        }
    }
}

/// Where to look for the key when a data folder is opened.
pub enum Keys {
    /// Only in the environment. `window` is the desktop app, which may create a key in the
    /// system keychain. Other commands only use a key that the desktop app created.
    Environment { window: bool },
    /// The key of a data folder that is already open.
    Same(Arc<Vault>),
    #[cfg(test)]
    None,
}

/// The keys of an open data folder. The first one encrypts; the others only decrypt.
#[derive(Default)]
pub struct Vault {
    keys: Vec<Key>,
    source: Option<Source>,
    problem: Option<String>,
    /// The credentials must be encrypted, so none may be saved without a key.
    required: bool,
    /// The desktop app opened the data folder.
    window: bool,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vault")
            .field("keys", &self.keys.len())
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl Vault {
    #[cfg(test)]
    pub fn from_lines(lines: &str) -> Result<Self> {
        Ok(Self {
            keys: parse_keys(lines)?,
            source: Some(Source::File),
            ..Default::default()
        })
    }

    fn current(&self) -> Option<&Key> {
        self.keys.first()
    }

    /// Why there is no key, although there should be one.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// Whether credentials can be saved.
    pub fn accepts_credentials(&self) -> bool {
        self.encrypts() || !self.required
    }

    /// Whether the desktop app uses this data folder, not a server.
    pub fn in_window(&self) -> bool {
        self.window
    }

    /// Whether credentials are encrypted when they are saved.
    pub fn encrypts(&self) -> bool {
        !self.keys.is_empty()
    }

    /// Encrypts a credential for one place. It cannot be decrypted for another one.
    /// The second value is the ID of the key, or `None` if this data folder has no encryption.
    pub fn seal(&self, place: &str, secret: &str) -> Result<(String, Option<String>)> {
        let Some(key) = self.current() else {
            ensure!(
                !self.required,
                "BillCraft cannot save credentials without its encryption key. {}",
                self.problem.as_deref().unwrap_or_default()
            );
            return Ok((secret.into(), None));
        };
        let mut nonce = [0; NONCE];
        getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!("Could not encrypt"))?;
        let payload = Payload {
            msg: secret.as_bytes(),
            aad: place.as_bytes(),
        };
        let encrypted = key
            .cipher
            .encrypt(&XNonce::from(nonce), payload)
            .map_err(|_| anyhow::anyhow!("Could not encrypt"))?;
        let text = STANDARD.encode([nonce.as_slice(), &encrypted].concat());
        Ok((text, Some(key.id.clone())))
    }

    /// The credential, or `None` if its key is missing or it belongs to another place.
    pub fn open(&self, place: &str, text: &str, key: Option<&str>) -> Option<String> {
        let Some(id) = key else {
            return Some(text.into());
        };
        let key = self.keys.iter().find(|key| key.id == id)?;
        let data = STANDARD.decode(text).ok()?;
        let (nonce, encrypted) = data.split_at_checked(NONCE)?;
        let nonce: [u8; NONCE] = nonce.try_into().ok()?;
        let payload = Payload {
            msg: encrypted,
            aad: place.as_bytes(),
        };
        let secret = key.cipher.decrypt(&XNonce::from(nonce), payload).ok()?;
        String::from_utf8(secret).ok()
    }

    fn resolve(keys: Keys, dir: &Path, used: Option<Source>) -> Arc<Self> {
        let window = match keys {
            #[cfg(test)]
            Keys::None => {
                return Arc::new(Self {
                    required: used.is_some(),
                    ..Default::default()
                })
            }
            Keys::Same(vault) => return vault,
            Keys::Environment { window } => window,
        };
        let mut vault = Self {
            window,
            ..Default::default()
        };
        let file = std::env::var_os(FILE_VARIABLE);
        if let Some(path) = file {
            vault.source = Some(Source::File);
            match key_file(Path::new(&path), dir) {
                Ok(keys) => vault.keys = keys,
                Err(error) => vault.problem = Some(format!("{FILE_VARIABLE}: {error:#}.")),
            }
        } else if cfg!(feature = "desktop") && (window || used == Some(Source::Keychain)) {
            vault.source = Some(Source::Keychain);
            match keychain::key(window) {
                Ok(Some(key)) => vault.keys.push(key),
                Ok(None) => vault.problem = Some("The system keychain has no key.".into()),
                Err(error) => {
                    vault.problem = Some(format!("The system keychain is not available: {error}."))
                }
            }
        }
        // Whoever sets a key file wants encryption, also before it was ever used.
        let wanted = used.is_some() || vault.source == Some(Source::File);
        vault.required = wanted && vault.keys.is_empty();
        if vault.required && vault.problem.is_none() {
            vault.problem = Some(format!("{FILE_VARIABLE} is not set."));
        }
        Arc::new(vault)
    }
}

fn parse_keys(text: &str) -> Result<Vec<Key>> {
    let keys = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(Key::parse)
        .collect::<Result<Vec<_>>>()?;
    ensure!(!keys.is_empty(), "The file has no key");
    Ok(keys)
}

/// The current key is on the first line. Earlier ones can follow, so that a key can be changed.
fn key_file(path: &Path, dir: &Path) -> Result<Vec<Key>> {
    use std::io::Read;
    ensure!(!path.as_os_str().is_empty(), "The path is empty");
    let path = path.canonicalize().context("Cannot read the file")?;
    if dir.canonicalize().is_ok_and(|dir| path.starts_with(dir)) {
        bail!("The file must not be in the data folder, because a copy of the folder would then contain the key");
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(16 * 1024).read_to_string(&mut text))
        .context("Cannot read the file")?;
    parse_keys(&text)
}

#[cfg(feature = "desktop")]
mod keychain {
    use super::Key;
    use anyhow::{ensure, Result};

    /// Held while the key is created. Dropping it, or the end of the process, releases it. On
    /// Linux, it must not depend on environment variables or folders, which can differ between
    /// two windows that share the keychain.
    #[cfg(target_os = "linux")]
    fn lock() -> Result<std::os::unix::net::UnixListener> {
        use std::os::unix::fs::MetadataExt;
        let user = std::fs::metadata("/proc/self")?.uid();
        lock_name(&format!("billcraft-keychain-{user}"))
    }

    #[cfg(not(target_os = "linux"))]
    fn lock() -> Result<std::fs::File> {
        let dir = crate::cli::user_data_dir();
        std::fs::create_dir_all(&dir)?;
        let file = std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(".billcraft-keychain.lock"))?;
        file.lock()?;
        Ok(file)
    }

    /// Only one process can have a socket with this name. It has no file.
    #[cfg(target_os = "linux")]
    fn lock_name(name: &str) -> Result<std::os::unix::net::UnixListener> {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixListener};
        let address = SocketAddr::from_abstract_name(name)?;
        for _ in 0..100 {
            match UnixListener::bind_addr(&address) {
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                result => return Ok(result?),
            }
        }
        anyhow::bail!("another BillCraft window is using it")
    }

    #[cfg(all(test, target_os = "linux"))]
    #[test]
    fn a_second_window_waits_for_the_lock() -> Result<()> {
        let name = format!("billcraft-test-{}", std::process::id());
        let first = lock_name(&name)?;
        let second = std::thread::spawn(move || lock_name(&name).map(drop));
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!second.is_finished());
        drop(first);
        second.join().unwrap()
    }

    /// The key in the keychain of the signed-in user, shared by all data folders.
    pub fn key(create: bool) -> Result<Option<Key>> {
        let entry = keyring::Entry::new("BillCraft", "Credential encryption key")?;
        let saved = || match entry.get_password() {
            Ok(text) => Key::parse(text.trim()).map(Some),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(error.into()),
        };
        if let Some(key) = saved()? {
            return Ok(Some(key));
        }
        if !create {
            return Ok(None);
        }
        // Two windows with different data folders can start at the same time.
        let _lock = lock()?;
        if let Some(key) = saved()? {
            return Ok(Some(key));
        }
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("Could not create a key"))?;
        let text = crate::store::hex(&bytes);
        entry.set_password(&text)?;
        // Never encrypt with a key that the keychain did not keep.
        ensure!(entry.get_password()? == text, "The key was not saved");
        Key::parse(&text).map(Some)
    }
}

#[cfg(not(feature = "desktop"))]
mod keychain {
    pub fn key(_create: bool) -> anyhow::Result<Option<super::Key>> {
        Ok(None)
    }
}

/// What the state needs to save its credentials. It is never serialized.
#[derive(Clone, Debug, Default)]
pub struct Secrets {
    pub vault: Arc<Vault>,
    /// Encrypted values without a usable key, by place. They stay until someone replaces them.
    unreadable: BTreeMap<String, Unreadable>,
    /// Credentials from before the encryption by place, while its key is not usable.
    plain: BTreeMap<String, Value>,
    /// Something was stored unencrypted or with an earlier key.
    outdated: bool,
}

#[derive(Clone, Debug)]
struct Unreadable {
    label: String,
    entry: Sealed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Sealed {
    key: String,
    data: String,
}

/// A value in the saved state that is, or could be, a credential.
struct Slot {
    place: String,
    label: String,
    secret: bool,
}

/// An unambiguous name for where a credential is saved.
fn place(parts: &[&str]) -> String {
    json!(parts).to_string()
}

pub fn smtp_place() -> String {
    place(&["smtp", "password"])
}

/// `pointer` is the JSON pointer of the setting in the integration.
pub fn integration_place(org: &str, id: &str, pointer: &str) -> String {
    place(&["integration", org, id, pointer])
}

pub fn config_place(org: &str, id: &str, key: &str) -> String {
    place(&["integration", org, id, "config", key])
}

pub fn destination_place(org: &str, id: &str, field: &str) -> String {
    place(&["destination", org, id, field])
}

pub fn notification_place(org: &str, field: &str) -> String {
    place(&["notifications", org, field])
}

fn described(schema: Option<&Value>, key: &str) -> bool {
    schema.is_some_and(|schema| schema[key].is_object())
}

/// Whether the plugin describes a setting as a password.
pub fn password_config(schema: Option<&Value>, key: &str) -> bool {
    schema.is_some_and(|schema| schema[key]["type"] == "password")
}

/// Whether a setting of a collector could be a credential.
fn secret_config(schema: Option<&Value>, key: &str) -> bool {
    password_config(schema, key) || !described(schema, key)
}

pub fn blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

// Indexing a mutable value would add missing keys.
fn items<'a>(value: &'a mut Value, key: &str) -> impl Iterator<Item = &'a mut Value> {
    let list = value.get_mut(key).and_then(Value::as_array_mut);
    list.into_iter().flatten()
}

fn fields<'a>(
    value: &'a mut Value,
    key: &str,
) -> impl Iterator<Item = (&'a String, &'a mut Value)> {
    let map = value.get_mut(key).and_then(Value::as_object_mut);
    map.into_iter().flatten()
}

/// Remembers which settings of collectors are passwords. A plugin update can change the type of a
/// setting, but not what a person entered.
pub fn classify(state: &mut crate::model::State) {
    for integration in &mut state.integrations {
        let plugin = state
            .plugins
            .get(&integration.org_id, &integration.plugin_id);
        let schema = plugin.map(|plugin| &plugin.definition["configSchema"]);
        let (org, id) = (&integration.org_id, &integration.id);
        let passwords = &integration.secret_config;
        let passwords = integration.config.iter().filter(|(key, value)| {
            (password_config(schema, key) || passwords.contains(*key))
                && (!blank(value) || state.secrets.is_unreadable(&config_place(org, id, key)))
        });
        integration.secret_config = passwords.map(|(key, _)| key.clone()).collect();
    }
}

/// Allows the unencrypted credentials of a data folder that was just opened to stay, if its key is
/// not usable. Call this after migrations, which can change where a credential is.
pub fn keep_existing(state: &mut crate::model::State) -> Result<()> {
    if state.secrets.vault.accepts_credentials() {
        return Ok(());
    }
    let mut plain = BTreeMap::new();
    visit(&mut credentials(state), |slot, value| {
        if slot.secret && !blank(value) {
            plain.insert(slot.place, value.clone());
        }
        Ok(())
    })?;
    state.secrets.plain = plain;
    Ok(())
}

/// Whether the value is an address that shows a credential.
pub fn credential_url(value: &Value) -> bool {
    address(value).is_some_and(|url| {
        !url.username().is_empty() || url.password().is_some() || url.query().is_some()
    })
}

/// The address, if the value is one. Texts such as "Reminder: Paid?" also parse, without a host.
fn address(value: &Value) -> Option<reqwest::Url> {
    let url = reqwest::Url::parse(value.as_str()?).ok()?;
    url.has_host().then_some(url)
}

/// Whether a setting of a destination cannot contain a credential. Backups without credentials
/// keep only these. An exporter can use the same names for other content, and any address in it
/// can have a key.
pub fn public_destination_field(field: &str, value: &Value) -> bool {
    if address(value).is_some() || value.as_str().is_some_and(|text| text.contains("://")) {
        return false;
    }
    matches!(
        field,
        "directoryPath"
            | "patternMode"
            | "subPathPattern"
            | "filePattern"
            | "recipientEmail"
            | "subject"
            | "body"
            | "sendAllDocumentsInSingleEmail"
            | "defaultTaxRate"
            | "defaultCurrency"
    )
}

/// Visits the credentials in the JSON form of the state.
fn visit(state: &mut Value, mut action: impl FnMut(Slot, &mut Value) -> Result<()>) -> Result<()> {
    let schemas: BTreeMap<(String, String), Value> = state["plugins"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|plugin| {
            let schema = plugin["definition"]["configSchema"].clone();
            let org = text(plugin, "org_id").to_owned();
            ((org, text(plugin, "id").to_owned()), schema)
        })
        .collect();
    if let Some(password) = state.pointer_mut("/settings/smtp/password") {
        let slot = Slot {
            place: smtp_place(),
            label: "Outgoing email (SMTP): password".into(),
            secret: true,
        };
        action(slot, password)?;
    }
    for integration in items(state, "integrations") {
        let (org, id) = (text(integration, "org_id"), text(integration, "id"));
        let (org, id) = (org.to_owned(), id.to_owned());
        let name = text(integration, "name").to_owned();
        let plugin = text(integration, "plugin_id").to_owned();
        // This also reads data from before plugins belonged to organizations.
        let schema = [&org, ""].into_iter().find_map(|org| {
            let plugin = (org.to_owned(), plugin.clone());
            schemas.get(&plugin).cloned()
        });
        for (pointer, label) in [
            ("/credentials/password", "password"),
            ("/credentials/otp_secret", "one-time code secret"),
            ("/email/password", "mailbox password"),
        ] {
            if let Some(value) = integration.pointer_mut(pointer) {
                let slot = Slot {
                    place: integration_place(&org, &id, pointer),
                    label: format!("{name}: {label}"),
                    secret: true,
                };
                action(slot, value)?;
            }
        }
        let passwords: Vec<String> =
            serde_json::from_value(integration["secret_config"].clone()).unwrap_or_default();
        let config = fields(integration, "config");
        for (key, value) in config {
            let slot = Slot {
                place: config_place(&org, &id, key),
                label: format!("{name}: {key}"),
                secret: passwords.contains(key) || secret_config(schema.as_ref(), key),
            };
            action(slot, value)?;
        }
    }
    for destination in items(state, "destinations") {
        let (org, id) = (text(destination, "org_id"), text(destination, "id"));
        let (org, id) = (org.to_owned(), id.to_owned());
        let name = text(destination, "name").to_owned();
        let secret: Vec<String> =
            serde_json::from_value(destination["secret_fields"].clone()).unwrap_or_default();
        for (key, value) in fields(destination, "fields") {
            let slot = Slot {
                place: destination_place(&org, &id, key),
                label: format!("{name}: {key}"),
                secret: secret.contains(key) || !public_destination_field(key, value),
            };
            action(slot, value)?;
        }
    }
    for (org, settings) in fields(state, "notifications") {
        for (field, label) in [("url", "webhook address"), ("service", "service address")] {
            let slot = Slot {
                place: notification_place(org, field),
                label: format!("Notifications: {label}"),
                secret: true,
            };
            // An empty address can be missing here, but its encrypted value can still exist.
            let mut address = settings.get(field).cloned().unwrap_or_else(|| json!(""));
            action(slot, &mut address)?;
            if settings.get(field).is_some() || !blank(&address) {
                settings[field] = address;
            }
        }
    }
    Ok(())
}

/// The JSON form of a state as [`visit`] needs it, without invoices and plugin modules.
fn credentials(state: &crate::model::State) -> Value {
    let plugins = state.plugins.every().iter().map(|plugin| {
        json!({"org_id": plugin.org_id, "id": plugin.id, "definition": {"configSchema": plugin.definition["configSchema"]}})
    });
    json!({
        "settings": state.settings,
        "plugins": plugins.collect::<Vec<_>>(),
        "integrations": state.integrations,
        "destinations": state.destinations,
        "notifications": state.notifications,
    })
}

pub fn has_credentials(state: &crate::model::State) -> Result<bool> {
    let mut found = false;
    visit(&mut credentials(state), |slot, value| {
        found |= slot.secret && !blank(value);
        Ok(())
    })?;
    Ok(found)
}

impl Secrets {
    pub fn new(vault: Arc<Vault>) -> Self {
        Self {
            vault,
            ..Default::default()
        }
    }

    /// Decrypts the credentials in the saved state. Those without a usable key become empty.
    pub fn open(vault: Arc<Vault>, state: &mut Value) -> Result<Self> {
        let mut secrets = Self::new(vault);
        let current = secrets.vault.current().map(|key| key.id.clone());
        let sealed = state.as_object_mut().and_then(|state| state.remove(SEALED));
        let mut sealed: BTreeMap<String, Sealed> = match sealed {
            Some(sealed) => serde_json::from_value(sealed)?,
            None => BTreeMap::new(),
        };
        visit(state, |slot, value| {
            let Some(entry) = sealed.remove(&slot.place) else {
                if slot.secret && !blank(value) {
                    secrets.outdated = true;
                }
                return Ok(());
            };
            let opened = secrets
                .vault
                .open(&slot.place, &entry.data, Some(&entry.key))
                .and_then(|text| serde_json::from_str(&text).ok());
            if let Some(opened) = opened {
                secrets.outdated |= Some(&entry.key) != current.as_ref();
                *value = opened;
            } else {
                let label = slot.label;
                let entry = Unreadable { label, entry };
                secrets.unreadable.insert(slot.place, entry);
            }
            Ok(())
        })?;
        Ok(secrets)
    }

    /// Encrypts the credentials in a state that is about to be saved, and returns what the state
    /// needs once that succeeded. The settings themselves become empty.
    pub fn seal(&self, state: &mut Value) -> Result<Self> {
        let mut next = Self::new(self.vault.clone());
        let mut sealed = BTreeMap::new();
        visit(state, |slot, value| {
            if blank(value) {
                if let Some(kept) = self.unreadable.get(&slot.place) {
                    sealed.insert(slot.place.clone(), kept.entry.clone());
                    next.unreadable.insert(slot.place, kept.clone());
                }
            } else if slot.secret {
                if self.plain.get(&slot.place) == Some(value) {
                    // It was already stored this way, so other settings can still be saved.
                    next.plain.insert(slot.place, value.clone());
                } else if let (data, Some(key)) =
                    self.vault.seal(&slot.place, &value.to_string())?
                {
                    sealed.insert(slot.place, Sealed { key, data });
                    *value = json!("");
                }
            }
            Ok(())
        })?;
        if !sealed.is_empty() {
            state[SEALED] = serde_json::to_value(sealed)?;
        }
        Ok(next)
    }

    /// Whether an encrypted value is saved that cannot be read. Its setting looks empty.
    pub fn is_unreadable(&self, place: &str) -> bool {
        self.unreadable.contains_key(place)
    }

    /// Whether a backup with credentials would miss some.
    pub fn any_unreadable(&self) -> bool {
        !self.unreadable.is_empty()
    }

    /// Removes the encrypted value of a setting that a person cleared.
    pub fn forget(&mut self, place: &str) {
        self.unreadable.remove(place);
    }
}

const TABLES: &str = "
    -- One row once credentials are encrypted. `cleanup` is set until the earlier values are gone
    -- from the free space of the database and from the snapshot of the previous storage format.
    CREATE TABLE IF NOT EXISTS credential_key (
        id INTEGER PRIMARY KEY CHECK (id = 1), key_id TEXT NOT NULL,
        source TEXT NOT NULL, cleanup INTEGER NOT NULL
    );";

pub fn create_table(db: &Connection) -> Result<()> {
    Ok(db.execute_batch(TABLES)?)
}

pub fn migrate(db: &Connection) -> Result<()> {
    create_table(db)?;
    for table in ["supplier_credentials", "erp_credentials"] {
        let exists: bool = db.query_row(
            "SELECT count(*) > 0 FROM pragma_table_info(?1) WHERE name = 'key_id'",
            [table],
            |row| row.get(0),
        )?;
        if !exists {
            // Without a key ID, the credential is not encrypted.
            db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN key_id TEXT;"))?;
        }
    }
    Ok(())
}

/// Records that this database has encrypted credentials, and that earlier ones may remain. This
/// belongs in the transaction that saves the first of them.
pub fn mark(db: &Connection, vault: &Vault) -> Result<()> {
    if let (Some(key), Some(source)) = (vault.current(), vault.source) {
        db.execute(
            "INSERT OR REPLACE INTO credential_key VALUES (1, ?1, ?2, 1)",
            [key.id.as_str(), source.name()],
        )?;
    }
    Ok(())
}

/// Finds the key for an open database.
pub fn unlock(db: &Connection, dir: &Path, keys: Keys) -> Result<Arc<Vault>> {
    let used: Option<String> = db
        .query_row("SELECT source FROM credential_key", [], |row| row.get(0))
        .optional()?;
    let used = used.map(|source| match source.as_str() {
        "keychain" => Source::Keychain,
        _ => Source::File,
    });
    Ok(Vault::resolve(keys, dir, used))
}

pub fn supplier_place(org: &str, plugin: &str, lookup: &str, reconcile: Option<&str>) -> String {
    json!(["supplier", org, plugin, lookup, reconcile]).to_string()
}

pub fn ocr_place(org: &str, provider: &str, address: &str) -> String {
    place(&["ocr", org, provider, address])
}

/// The secret of a person's authenticator app.
pub fn person_place(person: &str) -> String {
    place(&["person", person])
}

pub fn erp_place(connection: &str) -> String {
    place(&["erp", connection])
}

struct Row {
    table: &'static str,
    rowid: i64,
    place: String,
    label: String,
    /// The organization and ID of the data provider that the credential is for.
    provider: Option<(String, String)>,
    secret: String,
    key: Option<String>,
}

/// The credentials outside the state.
fn rows(db: &Connection) -> Result<Vec<Row>> {
    let mut rows = db
        .prepare(
            "SELECT rowid, org_id, plugin_id, lookup, reconcile, secret, key_id
             FROM supplier_credentials",
        )?
        .query_map([], |row| {
            let (org, plugin): (String, String) = (row.get(1)?, row.get(2)?);
            let reconcile: Option<String> = row.get(4)?;
            Ok(Row {
                table: "supplier_credentials",
                rowid: row.get(0)?,
                place: supplier_place(
                    &org,
                    &plugin,
                    &row.get::<_, String>(3)?,
                    reconcile.as_deref(),
                ),
                label: plugin.clone(),
                provider: Some((org, plugin)),
                secret: row.get(5)?,
                key: row.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let erp = db
        .prepare("SELECT rowid, connection_id, secret, key_id FROM erp_credentials")?
        .query_map([], |row| {
            Ok(Row {
                table: "erp_credentials",
                rowid: row.get(0)?,
                place: erp_place(&row.get::<_, String>(1)?),
                label: "ERP connection: credential".into(),
                provider: None,
                secret: row.get(2)?,
                key: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.extend(erp);
    let ocr = db
        .prepare("SELECT rowid, org_id, provider, address, secret, key_id FROM ocr_keys")?
        .query_map([], |row| {
            let (org, provider): (String, String) = (row.get(1)?, row.get(2)?);
            Ok(Row {
                table: "ocr_keys",
                rowid: row.get(0)?,
                place: ocr_place(&org, &provider, &row.get::<_, String>(3)?),
                label: format!("OCR provider {provider}: key"),
                secret: row.get(4)?,
                key: row.get(5)?,
                provider: None,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.extend(ocr);
    let codes = db
        .prepare("SELECT c.rowid, c.person, p.name, c.secret, c.key_id FROM person_codes c JOIN people p ON p.id = c.person")?
        .query_map([], |row| {
            Ok(Row {
                table: "person_codes",
                rowid: row.get(0)?,
                place: person_place(&row.get::<_, String>(1)?),
                label: format!("Codes of {}", row.get::<_, String>(2)?),
                provider: None,
                secret: row.get(3)?,
                key: row.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.extend(codes);
    Ok(rows)
}

/// Encrypts everything that is stored unencrypted or with an earlier key, and removes the
/// earlier values. An interrupted cleanup continues on the next start.
pub fn secure(db: &mut Connection, dir: &Path, state: &mut crate::model::State) -> Result<()> {
    let vault = state.secrets.vault.clone();
    let Some(current) = vault.current() else {
        return Ok(());
    };
    let used: Option<(String, bool)> = db
        .query_row("SELECT key_id, cleanup FROM credential_key", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    let outdated: Vec<Row> = rows(db)?
        .into_iter()
        .filter(|row| row.key.as_ref() != Some(&current.id))
        .collect();
    let changed = state.secrets.outdated
        || used.as_ref().is_none_or(|(key, _)| *key != current.id)
        || outdated.iter().any(|row| {
            vault
                .open(&row.place, &row.secret, row.key.as_deref())
                .is_some()
        });
    if changed {
        let tx = db.transaction()?;
        crate::database::save_state(&tx, state)?;
        for row in &outdated {
            let Some(secret) = vault.open(&row.place, &row.secret, row.key.as_deref()) else {
                continue;
            };
            let (text, key) = vault.seal(&row.place, &secret)?;
            tx.execute(
                &format!(
                    "UPDATE {} SET secret = ?1, key_id = ?2 WHERE rowid = ?3",
                    row.table
                ),
                params![text, key, row.rowid],
            )?;
        }
        mark(&tx, &vault)?;
        tx.commit()?;
    }
    if changed || used.is_some_and(|(_, cleanup)| cleanup) {
        if let Err(error) = clean_up(db, dir) {
            eprintln!("Credentials are encrypted, but earlier copies could not be removed yet. BillCraft tries again on the next start: {error:#}");
        }
    }
    Ok(())
}

fn clean_up(db: &Connection, dir: &Path) -> Result<()> {
    redact_snapshot(&dir.join("state.json"))?;
    db.execute_batch("VACUUM;")?;
    let busy: bool = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    ensure!(!busy, "The database is in use");
    db.execute("UPDATE credential_key SET cleanup = 0", [])?;
    Ok(())
}

/// Removes the credentials from the file that was imported into the database.
fn redact_snapshot(path: &Path) -> Result<()> {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let mut state: Value =
        serde_json::from_slice(&data).context("Could not read the credentials in state.json")?;
    let mut changed = false;
    visit(&mut state, |slot, value| {
        if slot.secret && !blank(value) {
            *value = json!("");
            changed = true;
        }
        Ok(())
    })?;
    if changed {
        let dir = path.parent().context("Invalid path")?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut file, &state)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
    }
    Ok(())
}

/// How credentials are stored, for the settings page.
pub fn status(state: &crate::model::State, db: &Connection) -> Result<Value> {
    let vault = &state.secrets.vault;
    let mut unreadable: Vec<String> = state
        .secrets
        .unreadable
        .values()
        .map(|entry| entry.label.clone())
        .collect();
    for row in rows(db)? {
        if vault
            .open(&row.place, &row.secret, row.key.as_deref())
            .is_none()
        {
            let provider = row.provider.as_ref();
            let plugin = provider.and_then(|(org, id)| state.plugins.get(org, id));
            unreadable.push(plugin.map_or(row.label, |plugin| format!("{}: key", plugin.name)));
        }
    }
    Ok(json!({
        "status": if vault.encrypts() { "encrypted" } else if vault.required { "locked" } else { "unencrypted" },
        "source": vault.source.map(Source::name),
        "problem": vault.problem,
        "unreadable": unreadable,
    }))
}

/// Keeps passwords, keys and tokens of BillCraft out of the programs that it starts. On Windows, it
/// also keeps them from opening a console window.
pub trait WithoutSecrets {
    fn without_secrets(&mut self) -> &mut Self;
}

#[cfg(windows)]
pub const NO_CONSOLE_WINDOW: u32 = 0x0800_0000;

fn own_variables() -> impl Iterator<Item = std::ffi::OsString> {
    std::env::vars_os().map(|(name, _)| name).filter(|name| {
        name.to_str()
            .is_some_and(|name| name.starts_with("BC_") || name.starts_with("BILLCRAFT_"))
    })
}

impl WithoutSecrets for tokio::process::Command {
    fn without_secrets(&mut self) -> &mut Self {
        for name in own_variables() {
            self.env_remove(name);
        }
        #[cfg(windows)]
        self.creation_flags(NO_CONSOLE_WINDOW);
        self
    }
}

#[cfg(feature = "desktop")]
impl WithoutSecrets for std::process::Command {
    fn without_secrets(&mut self) -> &mut Self {
        #[cfg(windows)]
        use std::os::windows::process::CommandExt;
        for name in own_variables() {
            self.env_remove(name);
        }
        #[cfg(windows)]
        self.creation_flags(NO_CONSOLE_WINDOW);
        self
    }
}

#[cfg(test)]
mod tests;
