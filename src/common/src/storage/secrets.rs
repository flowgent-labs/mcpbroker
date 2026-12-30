use std::collections::BTreeMap;

use aes_gcm::{
    aead::{Aead, AeadCore, KeyInit, OsRng, Payload},
    Aes256Gcm, Nonce,
};
use anyhow::{anyhow, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};

use crate::model::validate_name;

use super::VirtualServerStore;

pub type SecretValues = BTreeMap<String, String>;

#[derive(Deserialize, Serialize, sqlx::FromRow)]
pub struct SecretSummary {
    pub name: String,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

impl VirtualServerStore {
    pub async fn list_secrets(&self) -> Result<Vec<SecretSummary>> {
        Ok(sqlx::query_as(
            "SELECT name, status, CAST(created_at AS TEXT) AS created_at,
                    CAST(updated_at AS TEXT) AS updated_at FROM vms_secrets ORDER BY name",
        )
        .fetch_all(&self.0)
        .await?)
    }

    pub async fn create_secret(
        &self,
        name: &str,
        values: &SecretValues,
        key: &str,
    ) -> Result<bool> {
        validate_name(name)?;
        dotenv(values)?;
        let key = cipher(key)?;
        let mut transaction = self.0.begin().await?;
        let inserted = sqlx::query(
            "INSERT INTO vms_secrets (name) VALUES ($1) ON CONFLICT (name_key) DO NOTHING",
        )
        .bind(name)
        .execute(&mut *transaction)
        .await?
        .rows_affected()
            == 1;
        if !inserted {
            return Ok(false);
        }
        for (variable, value) in values {
            let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
            let associated = associated_data(name, variable);
            let encrypted = key
                .encrypt(
                    &nonce,
                    Payload {
                        msg: value.as_bytes(),
                        aad: &associated,
                    },
                )
                .map_err(|_| anyhow!("encrypt VMS secret value"))?;
            let mut envelope = nonce.to_vec();
            envelope.extend(encrypted);
            sqlx::query(
                "INSERT INTO vms_secret_kv (secret_id, key, value_encrypted)
                         SELECT id, $2, $3 FROM vms_secrets WHERE name_key = $1",
            )
            .bind(name.as_bytes())
            .bind(variable)
            .bind(envelope)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(true)
    }

    pub async fn secret_env(&self, name: &str, key: &str) -> Result<String> {
        validate_name(name)?;
        let key = cipher(key)?;
        let entries: Vec<(String, Vec<u8>)> = sqlx::query_as(
            "SELECT kv.key, kv.value_encrypted FROM vms_secret_kv kv
             JOIN vms_secrets s ON s.id = kv.secret_id WHERE s.name_key = $1 AND s.status = 'active'
             ORDER BY kv.key",
        )
        .bind(name.as_bytes())
        .fetch_all(&self.0)
        .await?;
        ensure!(!entries.is_empty(), "active VMS secret {name} is missing");
        let values = entries
            .into_iter()
            .map(|(variable, encrypted)| {
                let (nonce, ciphertext) = encrypted
                    .split_first_chunk::<12>()
                    .context("invalid VMS secret envelope")?;
                let associated = associated_data(name, &variable);
                let value = key
                    .decrypt(
                        Nonce::from_slice(nonce),
                        Payload {
                            msg: ciphertext,
                            aad: &associated,
                        },
                    )
                    .map_err(|_| anyhow!("decrypt VMS secret value"))?;
                Ok((
                    variable,
                    String::from_utf8(value).context("VMS secret value is not UTF-8")?,
                ))
            })
            .collect::<Result<SecretValues>>()?;
        dotenv(&values)
    }
}

pub(crate) fn validate_master_key(key: &str) -> Result<()> {
    if !key.is_empty() {
        cipher(key)?;
    }
    Ok(())
}

fn cipher(key: &str) -> Result<Aes256Gcm> {
    let key = STANDARD
        .decode(key.trim())
        .context("broker.master_key must be Base64")?;
    Aes256Gcm::new_from_slice(&key)
        .map_err(|_| anyhow!("broker.master_key must contain 32 Base64-encoded bytes"))
}

fn associated_data(name: &str, key: &str) -> Vec<u8> {
    format!("mcpbroker/vms-secret/{name}/{key}").into_bytes()
}

fn dotenv(values: &SecretValues) -> Result<String> {
    ensure!(
        (1..=256).contains(&values.len()),
        "a VMS secret requires 1 to 256 environment entries"
    );
    let mut out = String::new();
    for (key, value) in values {
        ensure!(
            !key.is_empty()
                && key.len() <= 128
                && key.bytes().enumerate().all(|(index, byte)| {
                    byte.is_ascii_uppercase()
                        || byte == b'_'
                        || (index > 0 && byte.is_ascii_digit())
                }),
            "invalid VMS secret environment variable name"
        );
        ensure!(
            value.len() <= 65536 && !value.contains(['\0', '\r']),
            "invalid VMS secret value"
        );
        out.push_str(key);
        out.push_str("=\"");
        for character in value.chars() {
            match character {
                '\n' => out.push_str("\\n"),
                '\\' | '"' | '$' => {
                    out.push('\\');
                    out.push(character);
                }
                _ => out.push(character),
            }
        }
        out.push_str("\"\n");
        ensure!(
            out.len() <= 512 * 1024,
            "VMS secret exceeds the dotenv size limit"
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[tokio::test]
    async fn encrypts_values_and_restores_dotenv_with_array_overrides() -> Result<()> {
        let mut config = Config::default();
        config.storage.sqlite.url = "sqlite::memory:".into();
        config.broker.manifests_dir = "fixture-manifests".into();
        let store = VirtualServerStore::connect(&config.storage, &config.secrets).await?;
        let key = STANDARD.encode([17; 32]);
        let token = "fixture \" token $literal \\ newline\nlast";
        let values = SecretValues::from([
            ("API_TOKEN".into(), token.into()),
            (
                "BROKER__ALLOWED_ORIGINS__0".into(),
                "https://example.test".into(),
            ),
            (
                "BROKER__ALLOWED_ORIGINS__1".into(),
                "https://second.example.test".into(),
            ),
        ]);
        assert!(store.create_secret("fixture", &values, &key).await?);
        assert!(!store.create_secret("fixture", &values, &key).await?);
        let bytes: Vec<u8> =
            sqlx::query_scalar("SELECT value_encrypted FROM vms_secret_kv WHERE key='API_TOKEN'")
                .fetch_one(&store.0)
                .await?;
        assert!(!bytes
            .windows(token.len())
            .any(|part| part == token.as_bytes()));
        assert!(store
            .secret_env("fixture", &STANDARD.encode([18; 32]))
            .await
            .is_err());
        let file = tempfile::NamedTempFile::new()?;
        std::fs::write(file.path(), store.secret_env("fixture", &key).await?)?;
        let loaded = config.load_secret_file(file.path())?;
        assert_eq!(loaded.secrets.resolve("API_TOKEN")?, token);
        assert_eq!(
            loaded.broker.allowed_origins,
            ["https://example.test", "https://second.example.test"]
        );
        assert_eq!(
            loaded.broker.manifests_dir,
            std::path::Path::new("fixture-manifests")
        );
        Ok(())
    }
}
