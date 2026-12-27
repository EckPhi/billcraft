use super::contract_v2::SupplierQuery;
use chrono::{DateTime, Utc};
use data_encoding::HEXLOWER;
use hmac::{Hmac, Mac};
use sha2::Sha256;

pub(crate) struct FallbackProofs([u8; 32]);

impl FallbackProofs {
    pub fn new() -> anyhow::Result<Self> {
        let mut key = [0; 32];
        getrandom::fill(&mut key)
            .map_err(|_| anyhow::anyhow!("Could not initialize supplier lookup proofs"))?;
        Ok(Self(key))
    }

    fn mac(&self, expires_at: i64, scope: [&str; 4], query: &SupplierQuery) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.0).expect("fixed HMAC key size");
        let message =
            serde_json::to_vec(&(expires_at, scope, query)).expect("serializable supplier query");
        mac.update(&message);
        mac
    }

    /// Identifies repeated lookups without storing what was looked up. The key changes with
    /// each start, so nobody can use the database to test for a number later.
    pub fn repeat_key(&self, org: &str, adapter: &str, query: &SupplierQuery) -> String {
        // Changed details still count as a lookup of the same number.
        let subject = match query {
            SupplierQuery::Identifier {
                jurisdiction,
                namespace,
                value,
                ..
            } => ["identifier", jurisdiction, namespace, value],
            SupplierQuery::NameLocation {
                jurisdiction,
                name,
                locality,
            } => ["name", jurisdiction, name, locality],
        };
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.0).expect("fixed HMAC key size");
        mac.update(
            &serde_json::to_vec(&("repeat", org, adapter, subject)).expect("serializable subject"),
        );
        HEXLOWER.encode(&mac.finalize().into_bytes())
    }

    pub fn issue(&self, now: DateTime<Utc>, scope: [&str; 4], query: &SupplierQuery) -> String {
        let expires_at = now.timestamp() + 600;
        let signature = self.mac(expires_at, scope, query).finalize().into_bytes();
        format!("{expires_at}.{}", HEXLOWER.encode(&signature))
    }

    pub fn verify(
        &self,
        token: &str,
        now: DateTime<Utc>,
        scope: [&str; 4],
        query: &SupplierQuery,
    ) -> bool {
        let Some((expires_at, signature)) = token.split_once('.') else {
            return false;
        };
        let Ok(expires_at) = expires_at.parse::<i64>() else {
            return false;
        };
        if expires_at <= now.timestamp() || signature.len() != 64 {
            return false;
        }
        let Ok(signature) = HEXLOWER.decode(signature.as_bytes()) else {
            return false;
        };
        self.mac(expires_at, scope, query)
            .verify_slice(&signature)
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn supplier_name_fallback_proof_expires_and_is_bound_to_activation() -> anyhow::Result<()> {
        let proofs = FallbackProofs::new()?;
        let now = Utc.with_ymd_and_hms(2026, 12, 22, 12, 0, 0).unwrap();
        let scope = ["org", "document", "provider", "activation"];
        let query = SupplierQuery::Identifier {
            jurisdiction: "AT".into(),
            namespace: "synthetic-company".into(),
            value: "0017".into(),
            holder: None,
            match_fields: vec![],
            requester_vat: None,
        };
        let proof = proofs.issue(now, scope, &query);
        assert!(proofs.verify(&proof, now, scope, &query));
        assert!(!proofs.verify(
            &proof,
            now,
            ["org", "document", "provider", "new-activation"],
            &query
        ));
        assert!(!proofs.verify(&proof, now + chrono::TimeDelta::minutes(10), scope, &query));
        Ok(())
    }
}
