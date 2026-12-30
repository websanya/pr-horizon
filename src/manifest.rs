//! Per-account GitHub App registration. The app survives a user disconnect.
use crate::auth::{EncryptedBlob, MasterKey};
use crate::github::GitHubAppConfig;
use anyhow::{Result, anyhow};
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

pub(crate) const OAUTH_PATH: &str = "/api/v1/auth/github/callback";
const PURPOSE: &str = "manifest-registration";

pub(crate) fn permissions() -> Value {
    json!({"metadata":"read","pull_requests":"read","checks":"read","issues":"read","statuses":"read","actions":"read"})
}

#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub(crate) struct Registration {
    pub(crate) client_id: String,
    pub(crate) client_secret: String,
    pub(crate) slug: String,
    pub(crate) origin: String,
}

impl Registration {
    pub(crate) fn install_url(&self) -> String {
        format!("https://github.com/apps/{}/installations/new", self.slug)
    }
    pub(crate) fn into_config(mut self) -> GitHubAppConfig {
        GitHubAppConfig {
            client_id: std::mem::take(&mut self.client_id),
            client_secret: SecretString::from(std::mem::take(&mut self.client_secret)),
            redirect_url: format!("{}{OAUTH_PATH}", self.origin),
        }
    }
}

pub(crate) async fn save(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    key: &MasterKey,
    app: &Registration,
) -> Result<bool> {
    let capacity = 128
        + 6 * (app.client_id.len() + app.client_secret.len() + app.origin.len() + app.slug.len());
    let mut payload = Zeroizing::new(Vec::with_capacity(capacity));
    serde_json::to_writer(&mut *payload, app)
        .map_err(|_| anyhow!("could not encode registration"))?;
    let blob = key.seal_payload(account_id, PURPOSE, &payload)?;
    let result = sqlx::query(
        "INSERT INTO github_app_registrations (account_id, nonce_b64, ciphertext_b64)
        SELECT id, ?2, ?3 FROM accounts WHERE id = ?1 AND connection_generation = ?4
          AND NOT EXISTS (SELECT 1 FROM encrypted_credentials WHERE account_id = ?1)
        ON CONFLICT(account_id) DO NOTHING",
    )
    .bind(account_id)
    .bind(blob.nonce_b64)
    .bind(blob.ciphertext_b64)
    .bind(generation)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub(crate) async fn load(
    pool: &SqlitePool,
    account_id: &str,
    key: &MasterKey,
) -> Result<Option<Registration>> {
    let Some(blob) = read_blob(pool, account_id).await? else {
        return Ok(None);
    };
    decode(account_id, key, &blob).map(Some)
}

pub(crate) async fn read_blob(
    pool: &SqlitePool,
    account_id: &str,
) -> Result<Option<EncryptedBlob>> {
    let Some(row) = sqlx::query(
        "SELECT nonce_b64,ciphertext_b64 FROM github_app_registrations WHERE account_id=?1",
    )
    .bind(account_id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    let blob = EncryptedBlob {
        nonce_b64: row.try_get("nonce_b64")?,
        ciphertext_b64: row.try_get("ciphertext_b64")?,
    };
    Ok(Some(blob))
}

pub(crate) fn decode(
    account_id: &str,
    key: &MasterKey,
    blob: &EncryptedBlob,
) -> Result<Registration> {
    let plaintext = key.open_payload(account_id, PURPOSE, blob)?;
    serde_json::from_slice(&plaintext).map_err(|_| anyhow!("invalid GitHub App registration"))
}

pub(crate) async fn forget(pool: &SqlitePool, account_id: &str) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let result = sqlx::query(
        "DELETE FROM github_app_registrations WHERE account_id=?1
        AND NOT EXISTS (SELECT 1 FROM encrypted_credentials WHERE account_id=?1)",
    )
    .bind(account_id)
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() != 1 {
        tx.rollback().await?;
        return Ok(false);
    }
    sqlx::query("UPDATE accounts SET connection_generation=connection_generation+1 WHERE id=?1")
        .bind(account_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}
