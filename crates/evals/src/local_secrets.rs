//! Read-only access to ColorWave's local secret broker vault.
//!
//! The Tauri app owns writes and brokered fetches. The eval CLI only needs a
//! native, non-env way to resolve judge credentials for local benchmark runs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use aes_gcm::aead::rand_core::{OsRng, RngCore};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde::{Deserialize, Serialize};

const SERVICE: &str = "ai.zaius.colorwave";
const VAULT_FILE: &str = "secrets.vault.json";
const VAULT_KEY_FILE: &str = "secrets.key";

#[derive(Debug, Deserialize, Serialize)]
struct VaultPlain {
    keys: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct VaultFile {
    version: u32,
    nonce: String,
    ciphertext: String,
}

pub fn get(account: &str) -> Result<Option<String>> {
    let Some(config_dir) = dirs::config_dir() else {
        return Ok(None);
    };
    get_from_dir(&config_dir.join(SERVICE), account)
}

pub fn import_env(account: &str) -> Result<bool> {
    let value = match std::env::var(account) {
        Ok(value) if !value.trim().is_empty() => value,
        _ => return Ok(false),
    };
    let config_dir = dirs::config_dir().context("no platform config dir for local secret vault")?;
    set_in_dir(&config_dir.join(SERVICE), account, &value)?;
    Ok(true)
}

fn get_from_dir(dir: &Path, account: &str) -> Result<Option<String>> {
    let vault_path = dir.join(VAULT_FILE);
    let key_path = dir.join(VAULT_KEY_FILE);
    if !vault_path.exists() || !key_path.exists() {
        return Ok(None);
    }

    let key = read_key(&key_path)?;
    let file: VaultFile = serde_json::from_slice(
        &std::fs::read(&vault_path)
            .with_context(|| format!("read local secret vault {}", vault_path.display()))?,
    )
    .with_context(|| format!("parse local secret vault {}", vault_path.display()))?;
    if file.version != 1 {
        anyhow::bail!("unsupported local secret vault version {}", file.version);
    }
    let nonce = B64
        .decode(file.nonce.as_bytes())
        .context("decode local secret vault nonce")?;
    if nonce.len() != 12 {
        anyhow::bail!(
            "local secret vault nonce is {} bytes, expected 12",
            nonce.len()
        );
    }
    let ciphertext = B64
        .decode(file.ciphertext.as_bytes())
        .context("decode local secret vault ciphertext")?;
    let cipher = Aes256Gcm::new_from_slice(&key).context("create local secret vault cipher")?;
    let plaintext = cipher
        .decrypt(Nonce::from_slice(&nonce), ciphertext.as_ref())
        .map_err(|_| anyhow::anyhow!("decrypt local secret vault"))?;
    let plain: VaultPlain =
        serde_json::from_slice(&plaintext).context("parse local secret vault plaintext")?;
    Ok(plain.keys.get(account).cloned())
}

fn set_in_dir(dir: &Path, account: &str, value: &str) -> Result<()> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("create local secret vault dir {}", dir.display()))?;
    let key_path = dir.join(VAULT_KEY_FILE);
    let vault_path = dir.join(VAULT_FILE);
    let key = if key_path.exists() {
        read_key(&key_path)?
    } else {
        let mut key = [0_u8; 32];
        OsRng.fill_bytes(&mut key);
        std::fs::write(&key_path, B64.encode(key))
            .with_context(|| format!("write local secret vault key {}", key_path.display()))?;
        restrict_owner_only(&key_path)?;
        key
    };

    let mut plain = if vault_path.exists() {
        read_plain(&vault_path, &key)?
    } else {
        VaultPlain {
            keys: BTreeMap::new(),
        }
    };
    plain.keys.insert(account.to_string(), value.to_string());
    write_plain(&vault_path, &key, &plain)
}

fn read_plain(vault_path: &Path, key: &[u8; 32]) -> Result<VaultPlain> {
    let file: VaultFile = serde_json::from_slice(
        &std::fs::read(vault_path)
            .with_context(|| format!("read local secret vault {}", vault_path.display()))?,
    )
    .with_context(|| format!("parse local secret vault {}", vault_path.display()))?;
    if file.version != 1 {
        anyhow::bail!("unsupported local secret vault version {}", file.version);
    }
    let nonce = B64
        .decode(file.nonce.as_bytes())
        .context("decode local secret vault nonce")?;
    if nonce.len() != 12 {
        anyhow::bail!(
            "local secret vault nonce is {} bytes, expected 12",
            nonce.len()
        );
    }
    let ciphertext = B64
        .decode(file.ciphertext.as_bytes())
        .context("decode local secret vault ciphertext")?;
    let cipher = Aes256Gcm::new_from_slice(key).context("create local secret vault cipher")?;
    let plaintext = cipher
        .decrypt(Nonce::from_slice(&nonce), ciphertext.as_ref())
        .map_err(|_| anyhow::anyhow!("decrypt local secret vault"))?;
    serde_json::from_slice(&plaintext).context("parse local secret vault plaintext")
}

fn write_plain(vault_path: &Path, key: &[u8; 32], plain: &VaultPlain) -> Result<()> {
    let cipher = Aes256Gcm::new_from_slice(key).context("create local secret vault cipher")?;
    let mut nonce = [0_u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let plaintext = serde_json::to_vec(plain).context("encode local secret vault plaintext")?;
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce), plaintext.as_ref())
        .map_err(|_| anyhow::anyhow!("encrypt local secret vault"))?;
    let file = VaultFile {
        version: 1,
        nonce: B64.encode(nonce),
        ciphertext: B64.encode(ciphertext),
    };
    std::fs::write(vault_path, serde_json::to_vec_pretty(&file)?)
        .with_context(|| format!("write local secret vault {}", vault_path.display()))?;
    restrict_owner_only(vault_path)?;
    Ok(())
}

fn read_key(path: &Path) -> Result<[u8; 32]> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("read local secret vault key {}", path.display()))?;
    let bytes = B64
        .decode(raw.trim().as_bytes())
        .context("decode local secret vault key")?;
    if bytes.len() != 32 {
        anyhow::bail!(
            "local secret vault key is {} bytes, expected 32",
            bytes.len()
        );
    }
    let mut key = [0_u8; 32];
    key.copy_from_slice(&bytes);
    Ok(key)
}

#[cfg(unix)]
fn restrict_owner_only(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path)
        .with_context(|| format!("stat {}", path.display()))?
        .permissions();
    perms.set_mode(0o600);
    std::fs::set_permissions(path, perms).with_context(|| format!("chmod {}", path.display()))
}

#[cfg(not(unix))]
fn restrict_owner_only(_path: &Path) -> Result<()> {
    Ok(())
}

pub fn configured_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join(SERVICE).join(VAULT_FILE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes_gcm::aead::Aead;
    use serde::Serialize;

    #[derive(Serialize)]
    struct TestVaultPlain<'a> {
        keys: BTreeMap<&'a str, &'a str>,
    }

    #[derive(Serialize)]
    struct TestVaultFile {
        version: u32,
        nonce: String,
        ciphertext: String,
    }

    #[test]
    fn reads_secret_from_local_vault_format() {
        let tmp = tempfile::tempdir().unwrap();
        let key = [7_u8; 32];
        let nonce = [3_u8; 12];
        std::fs::write(tmp.path().join(VAULT_KEY_FILE), B64.encode(key)).unwrap();
        let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
        let mut keys = BTreeMap::new();
        keys.insert("GEMINI_API_KEY", "test-key");
        let plaintext = serde_json::to_vec(&TestVaultPlain { keys }).unwrap();
        let ciphertext = cipher
            .encrypt(Nonce::from_slice(&nonce), plaintext.as_ref())
            .unwrap();
        let file = TestVaultFile {
            version: 1,
            nonce: B64.encode(nonce),
            ciphertext: B64.encode(ciphertext),
        };
        std::fs::write(
            tmp.path().join(VAULT_FILE),
            serde_json::to_vec_pretty(&file).unwrap(),
        )
        .unwrap();

        assert_eq!(
            get_from_dir(tmp.path(), "GEMINI_API_KEY")
                .unwrap()
                .as_deref(),
            Some("test-key")
        );
        assert_eq!(get_from_dir(tmp.path(), "MISSING").unwrap(), None);
    }

    #[test]
    fn writes_secret_without_printing_value() {
        let tmp = tempfile::tempdir().unwrap();
        set_in_dir(tmp.path(), "GEMINI_API_KEY", "test-key").unwrap();
        assert_eq!(
            get_from_dir(tmp.path(), "GEMINI_API_KEY")
                .unwrap()
                .as_deref(),
            Some("test-key")
        );
        let vault = std::fs::read_to_string(tmp.path().join(VAULT_FILE)).unwrap();
        assert!(!vault.contains("test-key"));
    }
}
