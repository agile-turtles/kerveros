// SPDX-License-Identifier: GPL-3.0-or-later
use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::crypto;

#[derive(Error, Debug)]
pub enum ManifestError {
    #[error("Serialization error: {0}")]
    Serialization(String),
    #[error("Crypto error: {0}")]
    Crypto(#[from] crypto::CryptoError),
}

pub type Result<T> = std::result::Result<T, ManifestError>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileEntry {
    pub name: String,
    #[serde(default)]
    pub folder: String,
    pub size: u64,
    pub checksum_sha256: String,
    pub uploaded_by: String,
    pub uploaded_at: DateTime<Utc>,
    pub version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub salt: [u8; 16],
    pub files: HashMap<String, FileEntry>,
}

/// Marks a `salt` field that carries the manifest revision (F1).
const REVISION_MAGIC: &[u8; 4] = b"KVR1";

/// The highest epoch the provider's clock may give (`next_epoch`): far below
/// u64::MAX, so writes after it still count up.
const MAX_CLOCK_EPOCH: u64 = (1 << 32) - 1024;

impl Manifest {
    /// The revision counter, which 2.0 raises on every manifest write. It
    /// lives in the `salt` field: nothing reads that field, and 1.2.0 keeps it
    /// unchanged on every write (it only fills it at random for a new
    /// manifest). So a 1.2.0 write keeps the revision, and a manifest that
    /// only 1.2.0 has written is revision 0.
    pub fn revision(&self) -> u64 {
        if &self.salt[..4] == REVISION_MAGIC {
            let mut be = [0u8; 8];
            be.copy_from_slice(&self.salt[4..12]);
            u64::from_be_bytes(be)
        } else {
            0
        }
    }

    /// The revision an accepted older list gets: the start of an epoch
    /// (the high 32 bits) above `seen`'s and at least `now_secs` (Unix
    /// seconds by the provider's clock; 0 when unknown). A teammate may have
    /// written revisions above this computer's mark on the abandoned list,
    /// so `seen + 1` could sit below them. The time also puts an accept on
    /// another computer that never saw those lists into a later epoch.
    pub fn next_epoch(seen: u64, now_secs: u64) -> u64 {
        // A clock at or past 2^32 s (2106, or a broken provider clock) is
        // capped below the last epoch: a revision of u64::MAX stays there
        // on every later write, and replays of it would pass.
        let now_epoch = now_secs.min(MAX_CLOCK_EPOCH);
        // Not `<< 32`: bits shifted out vanish. A saturating multiply stops
        // at u64::MAX (after 2^32 accepts).
        ((seen >> 32) + 1).max(now_epoch).saturating_mul(1 << 32)
    }

    pub fn set_revision(&mut self, revision: u64) {
        self.salt[..4].copy_from_slice(REVISION_MAGIC);
        self.salt[4..12].copy_from_slice(&revision.to_be_bytes());
    }

    pub fn new(salt: [u8; 16]) -> Self {
        Self {
            salt,
            files: HashMap::new(),
        }
    }

    pub fn add_file(&mut self, file_id: String, entry: FileEntry) {
        self.files.insert(file_id, entry);
    }

    pub fn remove_file(&mut self, file_id: &str) -> Option<FileEntry> {
        self.files.remove(file_id)
    }

    pub fn get_file(&self, file_id: &str) -> Option<&FileEntry> {
        self.files.get(file_id)
    }

    pub fn encrypt(&self, master_key: &[u8; 32]) -> Result<Vec<u8>> {
        let json =
            serde_json::to_vec(self).map_err(|e| ManifestError::Serialization(e.to_string()))?;
        let encrypted = crypto::encrypt_data(&json, master_key)?;
        Ok(encrypted)
    }

    pub fn decrypt(encrypted: &[u8], master_key: &[u8; 32]) -> Result<Self> {
        let json = crypto::decrypt_data(encrypted, master_key)?;
        let manifest: Self = serde_json::from_slice(&json)
            .map_err(|e| ManifestError::Serialization(e.to_string()))?;
        Ok(manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_entry() -> FileEntry {
        FileEntry {
            name: "report.pdf".to_string(),
            folder: String::new(),
            size: 1024,
            checksum_sha256: "abc123".to_string(),
            uploaded_by: "alice".to_string(),
            uploaded_at: Utc::now(),
            version: 1,
        }
    }

    #[test]
    fn next_epoch_is_above_every_revision_of_the_current_one() {
        assert_eq!(Manifest::next_epoch(0, 0), 1 << 32);
        assert_eq!(Manifest::next_epoch(5, 0), 1 << 32);
        assert_eq!(Manifest::next_epoch((1 << 32) - 1, 0), 1 << 32);
        assert_eq!(Manifest::next_epoch(1 << 32, 0), 2 << 32);
        assert_eq!(Manifest::next_epoch((1 << 32) + 7, 0), 2 << 32);
        assert_eq!(Manifest::next_epoch(u64::MAX, 0), u64::MAX);
        // The provider's time leads while it is above the count.
        let t = 1_800_000_000u64;
        assert_eq!(Manifest::next_epoch(5, t), t << 32);
        assert_eq!(Manifest::next_epoch((t << 32) + 9, t), (t + 1) << 32);
        // A clock past 2106 (or broken) never reaches the last epoch.
        assert_eq!(Manifest::next_epoch(0, u64::MAX), MAX_CLOCK_EPOCH << 32);
        assert_eq!(Manifest::next_epoch(0, 1 << 32), MAX_CLOCK_EPOCH << 32);
        assert!(Manifest::next_epoch(0, u64::MAX) < u64::MAX - (1 << 31));
    }

    #[test]
    fn revision_lives_in_the_salt_and_survives_a_round_trip() {
        let mut m = Manifest::new([7u8; 16]);
        assert_eq!(m.revision(), 0, "a 1.2.0 salt is revision 0");
        m.set_revision(41);
        assert_eq!(m.revision(), 41);
        m.set_revision(m.revision() + 1);
        assert_eq!(&m.salt[..4], b"KVR1");
        assert_eq!(&m.salt[12..], &[7u8; 4], "the rest of the salt stays");
        let key = [3u8; 32];
        let back = Manifest::decrypt(&m.encrypt(&key).unwrap(), &key).unwrap();
        assert_eq!(back.revision(), 42);
        // 1.2.0 sees an ordinary 16-byte salt.
        let json: serde_json::Value = serde_json::to_value(&back).unwrap();
        assert_eq!(json["salt"].as_array().unwrap().len(), 16);
    }

    #[test]
    fn test_manifest_encrypt_decrypt_roundtrip() {
        let salt = [0u8; 16];
        let master_key = [42u8; 32];
        let mut manifest = Manifest::new(salt);
        manifest.add_file("file-1".to_string(), make_test_entry());

        let encrypted = manifest.encrypt(&master_key).unwrap();
        let decrypted = Manifest::decrypt(&encrypted, &master_key).unwrap();

        assert_eq!(decrypted, manifest);
        assert!(decrypted.get_file("file-1").is_some());
    }

    #[test]
    fn test_manifest_decrypt_with_wrong_key_fails() {
        let salt = [0u8; 16];
        let master_key = [42u8; 32];
        let wrong_key = [99u8; 32];
        let mut manifest = Manifest::new(salt);
        manifest.add_file("file-1".to_string(), make_test_entry());

        let encrypted = manifest.encrypt(&master_key).unwrap();
        let result = Manifest::decrypt(&encrypted, &wrong_key);

        assert!(result.is_err(), "Decryption with wrong key must fail");
    }

    #[test]
    fn test_manifest_empty_roundtrip() {
        let salt = [0u8; 16];
        let master_key = [42u8; 32];
        let manifest = Manifest::new(salt);

        let encrypted = manifest.encrypt(&master_key).unwrap();
        let decrypted = Manifest::decrypt(&encrypted, &master_key).unwrap();

        assert_eq!(decrypted, manifest);
        assert_eq!(decrypted.files.len(), 0);
    }

    #[test]
    fn test_manifest_add_remove_file() {
        let salt = [0u8; 16];
        let mut manifest = Manifest::new(salt);

        manifest.add_file("file-1".to_string(), make_test_entry());
        assert_eq!(manifest.files.len(), 1);

        let removed = manifest.remove_file("file-1");
        assert!(removed.is_some());
        assert_eq!(manifest.files.len(), 0);
    }
}
