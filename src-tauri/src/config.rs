// SPDX-License-Identifier: GPL-3.0-or-later
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

#[derive(Error, Debug)]
pub enum ConfigError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("Keychain error: {0}")]
    Keychain(String),
    #[error("Could not determine home directory")]
    NoHomeDir,
}

pub type Result<T> = std::result::Result<T, ConfigError>;

// ---------------------------------------------------------------------------
// SavedConfig
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedConfig {
    pub endpoint: String,
    pub bucket: String,
    pub access_key: String,
    pub secret_key: String,
    pub region: String,
    pub display_name: String,
    pub default_lock_type: String,
    pub default_ttl_hours: i64,
    #[serde(default)]
    pub workspace_dir: Option<String>,
    /// Random id of this install, written into lock files so a lock stays
    /// yours after a display-name change. Created on first setup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_id: Option<String>,
}

impl SavedConfig {
    /// False after "Forget on this computer": only the install id is left.
    pub fn has_connection(&self) -> bool {
        !self.endpoint.trim().is_empty() && !self.bucket.trim().is_empty()
    }
}

/// Default folder for checked-out files on a new setup: visible, and apart
/// from the app's own files in `~/.kerveros`.
pub fn default_workspace_dir() -> Result<PathBuf> {
    Ok(dirs::home_dir()
        .ok_or(ConfigError::NoHomeDir)?
        .join("Kerveros"))
}

/// The folder versions before 2.0 used when no folder was set. Configs from
/// then keep it, because their checked-out files live there.
pub fn legacy_workspace_dir() -> Result<PathBuf> {
    Ok(dirs::home_dir()
        .ok_or(ConfigError::NoHomeDir)?
        .join(".kerveros"))
}

// ---------------------------------------------------------------------------
// Config path
// ---------------------------------------------------------------------------

pub fn config_path() -> Result<PathBuf> {
    let home = dirs::home_dir().ok_or(ConfigError::NoHomeDir)?;
    Ok(home.join(".kerveros").join("config.json"))
}

// ---------------------------------------------------------------------------
// Save / Load config (JSON on disk)
// ---------------------------------------------------------------------------

pub fn save_config(config: &SavedConfig) -> Result<()> {
    let path = config_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        // ~/.kerveros holds the config, and it is the workspace of configs
        // from 1.2.0, which created it 0755.
        let _ = crate::local::make_dir_private(parent);
    }
    let json = serde_json::to_string_pretty(config)?;
    atomic_write(&path, json.as_bytes())?;
    // Restrict config file to owner-only (contains S3 credentials)
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Write data to a temp file in the same directory, fsync, then rename
/// atomically. This prevents corruption if the process crashes mid-write —
/// the fsync ensures the data hits disk before the rename makes it visible,
/// so a power loss can't leave a truncated config (which holds the S3
/// credentials the app needs to reconnect).
fn atomic_write(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path.parent().unwrap_or(std::path::Path::new("."));
    let tmp = parent.join(format!(".kv-{}.tmp", uuid::Uuid::new_v4().simple()));
    let result = (|| {
        // Created owner-only before any secret is written to it.
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// "Forget on this computer": delete the keychain passphrase, then drop the
/// saved bucket, keys, name and folder. The passphrase goes first: if that
/// fails, the config still names the bucket and the user can retry. The
/// install id stays, so locks taken on this computer stay its own.
pub fn forget_connection() -> Result<()> {
    let path = config_path()?;
    if let Some(saved) = load_config()? {
        if !saved.bucket.is_empty() {
            delete_passphrase(&saved.bucket)?;
        }
    }
    forget_connection_at(&path)?;
    Ok(())
}

/// Blanks the connection in `path`; returns the bucket it named.
fn forget_connection_at(path: &std::path::Path) -> Result<Option<String>> {
    if !path.exists() {
        return Ok(None);
    }
    let saved: SavedConfig = serde_json::from_str(&fs::read_to_string(path)?)?;
    let kept = SavedConfig {
        endpoint: String::new(),
        bucket: String::new(),
        access_key: String::new(),
        secret_key: String::new(),
        region: String::new(),
        display_name: String::new(),
        default_lock_type: "timed".to_string(),
        default_ttl_hours: 2,
        workspace_dir: None,
        install_id: saved.install_id,
    };
    atomic_write(path, serde_json::to_string_pretty(&kept)?.as_bytes())?;
    Ok(Some(saved.bucket).filter(|b| !b.is_empty()))
}

pub fn load_config() -> Result<Option<SavedConfig>> {
    let path = config_path()?;
    if !path.exists() {
        return Ok(None);
    }
    let data = fs::read_to_string(&path)?;
    let config: SavedConfig = serde_json::from_str(&data)?;
    Ok(Some(config))
}

// ---------------------------------------------------------------------------
// Keychain helpers (passphrase)
// ---------------------------------------------------------------------------

pub fn save_passphrase(bucket: &str, passphrase: &str) -> Result<()> {
    let entry = keyring::Entry::new("kerveros", bucket)
        .map_err(|e| ConfigError::Keychain(e.to_string()))?;
    entry
        .set_password(passphrase)
        .map_err(|e| ConfigError::Keychain(e.to_string()))?;
    Ok(())
}

pub fn delete_passphrase(bucket: &str) -> Result<()> {
    let entry = keyring::Entry::new("kerveros", bucket)
        .map_err(|e| ConfigError::Keychain(e.to_string()))?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(ConfigError::Keychain(e.to_string())),
    }
}

pub fn load_passphrase(bucket: &str) -> Result<Option<String>> {
    let entry = keyring::Entry::new("kerveros", bucket)
        .map_err(|e| ConfigError::Keychain(e.to_string()))?;
    match entry.get_password() {
        Ok(password) => Ok(Some(password)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(ConfigError::Keychain(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forget_keeps_only_the_install_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let saved = SavedConfig {
            endpoint: "https://s3.example".into(),
            bucket: "clinic".into(),
            access_key: "AK".into(),
            secret_key: "SK".into(),
            region: "auto".into(),
            display_name: "Maria".into(),
            default_lock_type: "indefinite".into(),
            default_ttl_hours: 8,
            workspace_dir: Some("/Users/maria/Kerveros".into()),
            install_id: Some("0f0f".into()),
        };
        atomic_write(&path, serde_json::to_string(&saved).unwrap().as_bytes()).unwrap();

        assert_eq!(
            forget_connection_at(&path).unwrap().as_deref(),
            Some("clinic")
        );
        let raw = fs::read_to_string(&path).unwrap();
        for secret in ["s3.example", "clinic", "AK", "SK", "Maria", "/Users/maria"] {
            assert!(!raw.contains(secret), "{secret} survived the forget");
        }
        let left: SavedConfig = serde_json::from_str(&raw).unwrap();
        assert_eq!(left.install_id.as_deref(), Some("0f0f"));
        assert!(!left.has_connection());
        // A second forget is harmless and names no bucket.
        assert_eq!(forget_connection_at(&path).unwrap(), None);
    }
}
