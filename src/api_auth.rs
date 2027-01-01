//! Opaque API credentials. Raw secrets never enter the serializable application State.
use crate::store::{hex, Store};
use anyhow::{ensure, Result};
use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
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

#[derive(Clone, Debug, Serialize)]
pub struct Credential {
    pub id: String,
    pub label: String,
    pub org_id: String,
    pub scopes: Vec<String>,
    pub created_at: String,
    pub revoked_at: Option<String>,
}

impl Credential {
    pub fn has(&self, scope: &str) -> bool {
        self.scopes.iter().any(|known| known == scope)
    }
}

impl Store {
    pub fn create_api_credential(
        &self,
        label: &str,
        org: &str,
        scopes: Vec<String>,
    ) -> Result<(Credential, Secret)> {
        ensure!(
            !label.trim().is_empty() && label.len() <= 100,
            "Enter a credential name (up to 100 characters)"
        );
        ensure!(
            !scopes.is_empty()
                && scopes.iter().all(|s| matches!(
                    s.as_str(),
                    "read" | "finance" | "upload" | "collect" | "notify" | "edit" | "erp"
                )),
            "Choose read, finance, upload, collect, notify, edit, or erp scopes"
        );
        let has = |name: &str| scopes.iter().any(|scope| scope == name);
        ensure!(
            has("read") || !(has("edit") || has("erp")),
            "The edit and erp scopes also need read"
        );
        // Hold state while persisting, matching Store's state -> database lock order.
        self.read(|state| {
            ensure!(state.organizations.iter().any(|o| o.id == org), "Unknown organization");
            let mut random = [0u8; 32];
            getrandom::fill(&mut random).map_err(|_| anyhow::anyhow!("Could not generate credential"))?;
            let token = Secret::new(format!("bc_{}", hex(&random)))?;
            let credential = Credential { id: uuid::Uuid::new_v4().to_string(), label: label.trim().into(), org_id: org.into(), scopes, created_at: Utc::now().to_rfc3339(), revoked_at: None };
            self.db.lock().unwrap().execute("INSERT INTO api_credentials (id,label,org_id,scopes,digest,created_at) VALUES (?1,?2,?3,?4,?5,?6)", params![credential.id, credential.label, org, serde_json::to_string(&credential.scopes)?, hex(&Sha256::digest(token.expose())), credential.created_at])?;
            Ok((credential, token))
        })
    }

    pub fn api_credentials(&self) -> Result<Vec<Credential>> {
        let db = self.db.lock().unwrap();
        let mut stmt = db.prepare("SELECT id,label,org_id,scopes,created_at,revoked_at FROM api_credentials ORDER BY created_at")?;
        let result = stmt
            .query_map([], credential_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(result)
    }

    pub fn revoke_api_credential(&self, id: &str) -> Result<bool> {
        Ok(self.db.lock().unwrap().execute(
            "UPDATE api_credentials SET revoked_at = COALESCE(revoked_at, ?1) WHERE id = ?2",
            params![Utc::now().to_rfc3339(), id],
        )? > 0)
    }

    pub fn authenticate_api(&self, token: &str) -> Result<Option<Credential>> {
        self.read(|state| {
            let credential = self.db.lock().unwrap().query_row("SELECT id,label,org_id,scopes,created_at,revoked_at FROM api_credentials WHERE digest = ?1 AND revoked_at IS NULL", [hex(&Sha256::digest(token))], credential_row).optional()?;
            Ok(credential.filter(|c| state.organizations.iter().any(|o| o.id == c.org_id)))
        })
    }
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
        assert!(store
            .create_api_credential("bad", "missing", vec!["read".into()])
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
        store.revoke_api_credential(&meta.id)?;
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
        assert!(store.revoke_api_credential(&meta.id).is_err());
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
