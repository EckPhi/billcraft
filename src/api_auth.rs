//! Opaque API credentials. Raw secrets never enter the serializable application State.
use crate::people::{Person, Role};
use crate::store::{hex, Store};
use anyhow::{ensure, Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub struct Secret(String);
impl Secret {
    pub fn new(value: String) -> Result<Self> {
        let value = value
            .strip_suffix("\r\n")
            .or_else(|| value.strip_suffix('\n'))
            .unwrap_or(&value);
        ensure!(
            !value.is_empty() && value.len() <= 4096 && value.bytes().all(|b| b.is_ascii_graphic()),
            "Invalid credential"
        );
        Ok(Self(value.to_owned()))
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}
impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// What a key may do, with the least role that its owner needs. An editor can also have the right
/// of the same name. Without either, the key keeps the scope, but it has no effect.
const SCOPES: &[(&str, Role)] = &[
    ("read", Role::Reader),
    ("finance", Role::Reader),
    ("upload", Role::Editor),
    ("collect", Role::Editor),
    ("edit", Role::Editor),
    ("erp", Role::Editor),
    ("notify", Role::Admin),
    ("tags:change", Role::Admin),
    ("rules:read", Role::Reader),
    ("rules:change", Role::Admin),
    ("mappings:read", Role::Admin),
    ("mappings:change", Role::Admin),
    ("organizations:read", Role::Admin),
    ("organizations:change", Role::Admin),
    ("integrations:read", Role::Admin),
    ("integrations:change", Role::Admin),
    ("plugins:read", Role::Admin),
    ("plugins:change", Role::Admin),
    (DEVELOP_PLUGINS, Role::Admin),
    ("server:read", Role::Admin),
    ("backups:create", Role::Admin),
];

/// The tools at `/mcp`. They work in all organizations, because plugin development covers all of them.
const DEVELOP_PLUGINS: &str = "plugins:develop";

/// Scopes that only work while the server lets programs manage settings.
pub fn manages_settings(scope: &str) -> bool {
    scope.contains(':')
}

/// Whether the person may still do what the scope is for.
pub fn permits(owner: &Person, scope: &str) -> bool {
    least_role(scope).is_some_and(|least| owner.role >= least || owner.has_right(scope))
}

fn least_role(scope: &str) -> Option<Role> {
    let found = SCOPES.iter().find(|(known, _)| *known == scope);
    found.map(|(_, role)| *role)
}

const COLUMNS: &str =
    "id, label, org_id, scopes, created_at, revoked_at, owner, all_organizations, last_used_at";

#[derive(Clone, Debug, Serialize)]
pub struct Credential {
    pub id: String,
    pub label: String,
    /// Empty if the key works in all organizations of its owner. In a request, always the
    /// organization that the request chose.
    pub org_id: String,
    pub scopes: Vec<String>,
    pub created_at: String,
    pub revoked_at: Option<String>,
    /// The ID of a person. None for a key from before keys belonged to people.
    pub owner: Option<String>,
    pub all_organizations: bool,
    pub last_used_at: Option<String>,
}

impl Credential {
    pub fn has(&self, scope: &str) -> bool {
        self.scopes.iter().any(|known| known == scope)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyInput {
    pub label: String,
    /// None for all organizations that the owner sees. It has to be named, because leaving it out
    /// must not widen a key.
    #[serde(deserialize_with = "Option::deserialize")]
    pub org_id: Option<String>,
    pub scopes: Vec<String>,
}

fn check_scopes(scopes: &[String], permits: impl Fn(&str, Role) -> bool) -> Result<()> {
    ensure!(!scopes.is_empty(), "Choose what the key may do");
    for scope in scopes {
        let least = least_role(scope).with_context(|| format!("Unknown permission: {scope}"))?;
        ensure!(
            permits(scope, least),
            "Your role does not permit this: {scope}"
        );
    }
    let has = |name: &str| scopes.iter().any(|scope| scope == name);
    ensure!(
        has("read") || !(has("edit") || has("erp")),
        "A key that changes invoices or sends them to the ERP also needs to read them"
    );
    Ok(())
}

fn check_label(label: &str) -> Result<&str> {
    let label = label.trim();
    ensure!(
        !label.is_empty() && label.chars().count() <= 100,
        "Enter a name for the key (up to 100 characters)"
    );
    Ok(label)
}

fn new_secret() -> Result<Secret> {
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|_| anyhow::anyhow!("Could not generate a key"))?;
    Secret::new(format!("bc_{}", hex(&random)))
}

fn digest(secret: &str) -> String {
    hex(&Sha256::digest(secret))
}

impl Store {
    /// Adds a key for this person, or changes the one with this ID. Only a new key has a secret.
    pub fn save_key(
        &self,
        owner: &Person,
        id: Option<&str>,
        input: &KeyInput,
    ) -> Result<(Credential, Option<Secret>)> {
        let label = check_label(&input.label)?;
        check_scopes(&input.scopes, |scope, least| {
            owner.role >= least || owner.has_right(scope)
        })?;
        let scopes = serde_json::to_string(&input.scopes)?;
        let all = input.org_id.is_none();
        ensure!(
            all || !input.scopes.iter().any(|scope| scope == DEVELOP_PLUGINS),
            "Plugin development covers all organizations. Choose all organizations for a key for plugin development"
        );
        let org = input.org_id.as_deref().unwrap_or_default();
        // Hold the state, so that the organization does not disappear. State comes before database.
        self.read(|state| {
            let known = state.organizations.iter().any(|known| known.id == org);
            ensure!(all || known && owner.sees(org), "Unknown organization");
            let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
            let (id, secret) = match id {
                Some(id) => {
                    let changed = db.execute(
                        "UPDATE api_credentials
                         SET label = ?3, org_id = ?4, all_organizations = ?5, scopes = ?6
                         WHERE id = ?1 AND owner = ?2 AND revoked_at IS NULL",
                        params![id, owner.id, label, org, all, scopes],
                    )?;
                    ensure!(changed == 1, "This key no longer exists");
                    (id.to_owned(), None)
                }
                None => {
                    let (id, secret) = (uuid::Uuid::new_v4().to_string(), new_secret()?);
                    // Not if the person was removed in the meantime.
                    let added = db.execute(
                        "INSERT INTO api_credentials
                            (id, owner, label, org_id, all_organizations, scopes, digest, created_at)
                         SELECT ?1, id, ?3, ?4, ?5, ?6, ?7, ?8 FROM people WHERE id = ?2",
                        params![
                            id,
                            owner.id,
                            label,
                            org,
                            all,
                            scopes,
                            digest(secret.expose()),
                            Utc::now().to_rfc3339()
                        ],
                    )?;
                    ensure!(added == 1, "This person no longer has access");
                    (id, Some(secret))
                }
            };
            let sql = format!("SELECT {COLUMNS} FROM api_credentials WHERE id = ?1");
            Ok((db.query_row(&sql, [id], credential_row)?, secret))
        })
    }

    /// A key as it was before keys belonged to people.
    #[cfg(test)]
    pub fn create_api_credential(
        &self,
        label: &str,
        org: &str,
        scopes: Vec<String>,
    ) -> Result<(Credential, Secret)> {
        let (id, secret) = (uuid::Uuid::new_v4().to_string(), new_secret()?);
        check_scopes(&scopes, |_, _| true)?;
        let db = self.db.lock().unwrap();
        db.execute(
            "INSERT INTO api_credentials (id, label, org_id, scopes, digest, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id,
                label,
                org,
                serde_json::to_string(&scopes)?,
                digest(secret.expose()),
                Utc::now().to_rfc3339()
            ],
        )?;
        let sql = format!("SELECT {COLUMNS} FROM api_credentials WHERE id = ?1");
        Ok((db.query_row(&sql, [id], credential_row)?, secret))
    }

    pub fn api_credentials(&self) -> Result<Vec<Credential>> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let sql = format!("SELECT {COLUMNS} FROM api_credentials ORDER BY created_at");
        let mut stmt = db.prepare(&sql)?;
        let result = stmt
            .query_map([], credential_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(result)
    }

    /// Ends a key. With `owner`, only if it belongs to this person.
    pub fn revoke_api_credential(&self, id: &str, owner: Option<&str>) -> Result<bool> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let revoked = db.execute(
            "UPDATE api_credentials SET revoked_at = COALESCE(revoked_at, ?1)
             WHERE id = ?2 AND (?3 IS NULL OR owner = ?3)",
            params![Utc::now().to_rfc3339(), id, owner],
        )?;
        Ok(revoked > 0)
    }

    pub fn authenticate_api(&self, token: &str) -> Result<Option<Credential>> {
        self.read(|state| {
            let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
            let sql = format!(
                "SELECT {COLUMNS} FROM api_credentials WHERE digest = ?1 AND revoked_at IS NULL"
            );
            let found = db
                .query_row(&sql, [digest(token)], credential_row)
                .optional()?;
            let exists = |key: &Credential| {
                key.all_organizations || state.organizations.iter().any(|o| o.id == key.org_id)
            };
            Ok(found.filter(exists))
        })
    }

    /// Why this key may not use the tools for plugin development, or `None` if it may.
    pub fn refuses_plugin_development(&self, token: &str) -> Result<Option<&'static str>> {
        let key = self.authenticate_api(token)?;
        let Some(key) = key.filter(|key| key.has(DEVELOP_PLUGINS) && key.all_organizations) else {
            return Ok(Some(
                "This needs a key with the permission Plugin development (MCP)",
            ));
        };
        let owner = key.owner.as_deref().map(|id| self.person(id)).transpose()?;
        let Some(owner) = owner.flatten() else {
            return Ok(Some("The person who owns this key no longer has access"));
        };
        if !permits(&owner, DEVELOP_PLUGINS) {
            return Ok(Some("Only the key of an administrator can develop plugins"));
        }
        if !self.is_secured_administrator(&owner.id)? {
            return Ok(Some(
                "The person who owns this key has to set up a passkey or codes first",
            ));
        }
        if !self.read(|state| state.settings.programs_manage_settings) {
            return Ok(Some(
                "Programs may not manage settings on this server. An administrator can allow it under Settings, Server",
            ));
        }
        self.key_used(&key.id)?;
        Ok(None)
    }

    /// Notes that a key was used, at most once a minute.
    pub fn key_used(&self, id: &str) -> Result<()> {
        let now = Utc::now();
        let recently = now - chrono::Duration::minutes(1);
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        db.execute(
            "UPDATE api_credentials SET last_used_at = ?2
             WHERE id = ?1 AND (last_used_at IS NULL OR last_used_at < ?3)",
            [id, &now.to_rfc3339(), &recently.to_rfc3339()],
        )?;
        Ok(())
    }
}

/// Keys from before they belonged to people have no owner.
pub fn migrate(db: &Connection) -> Result<()> {
    for (column, kind) in [
        ("owner", "TEXT"),
        ("all_organizations", "INTEGER NOT NULL DEFAULT 0"),
        ("last_used_at", "TEXT"),
    ] {
        let exists: bool = db.query_row(
            "SELECT count(*) > 0 FROM pragma_table_info('api_credentials') WHERE name = ?1",
            [column],
            |row| row.get(0),
        )?;
        if !exists {
            db.execute_batch(&format!(
                "ALTER TABLE api_credentials ADD COLUMN {column} {kind};"
            ))?;
        }
    }
    Ok(())
}

fn credential_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Credential> {
    let scopes: String = row.get(3)?;
    Ok(Credential {
        id: row.get(0)?,
        label: row.get(1)?,
        org_id: row.get(2)?,
        scopes: serde_json::from_str(&scopes).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                3,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
        created_at: row.get(4)?,
        revoked_at: row.get(5)?,
        owner: row.get(6)?,
        all_organizations: row.get(7)?,
        last_used_at: row.get(8)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credentials_persist_and_revoke_without_serializing_secrets() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let org = store.org("").id;
        assert!(store.create_api_credential("bad", &org, vec![]).is_err());
        assert!(store
            .create_api_credential("bad", &org, vec!["admin".into()])
            .is_err());
        let (meta, secret) = store.create_api_credential("robot", &org, vec!["read".into()])?;
        assert!(!format!("{secret:?}").contains(secret.expose()));
        assert!(!serde_json::to_string(&store.api_credentials()?)?.contains(secret.expose()));
        assert!(!store
            .read(serde_json::to_string)?
            .contains("api_credentials"));
        drop(store);
        let store = Store::open(dir.path())?;
        assert!(store.authenticate_api(secret.expose())?.is_some());
        store.revoke_api_credential(&meta.id, None)?;
        drop(store);
        assert!(Store::open(dir.path())?
            .authenticate_api(secret.expose())?
            .is_none());
        Ok(())
    }
}

#[cfg(test)]
mod storage_tests {
    use super::*;
    #[test]
    fn revoked_or_deleted_organizations_and_failed_writes_deny_access() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let org = store.org("").id;
        let (meta, secret) = store.create_api_credential("reader", &org, vec!["read".into()])?;
        store.update(|state| state.organizations.clear());
        assert!(store.authenticate_api(secret.expose())?.is_none());
        store
            .db
            .lock()
            .unwrap()
            .execute_batch("DROP TABLE api_credentials")?;
        assert!(store.revoke_api_credential(&meta.id, None).is_err());
        assert!(store.authenticate_api(secret.expose()).is_err());
        Ok(())
    }
    #[test]
    fn version_one_database_is_upgraded_without_losing_organization_data() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let org = store.org("").id;
        store
            .db
            .lock()
            .unwrap()
            .execute_batch("DROP TABLE api_credentials; PRAGMA user_version=1")?;
        drop(store);
        let store = Store::open(dir.path())?;
        assert_eq!(store.org("").id, org);
        let (_, secret) = store.create_api_credential("reader", &org, vec!["read".into()])?;
        assert!(store.authenticate_api(secret.expose())?.is_some());
        Ok(())
    }
}
