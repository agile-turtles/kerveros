// SPDX-License-Identifier: GPL-3.0-or-later
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Error, Debug)]
pub enum LockError {
    #[error("File is locked by {locked_by} since {locked_at}")]
    AlreadyLocked {
        locked_by: String,
        locked_at: DateTime<Utc>,
    },
    #[error("Lock not found for file: {0}")]
    NotFound(String),
    #[error("S3 error: {0}")]
    S3(String),
    #[error("Serialization error: {0}")]
    Serialization(String),
}

pub type Result<T> = std::result::Result<T, LockError>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockType {
    Timed,
    Indefinite,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockFile {
    pub file_id: String,
    pub locked_by: String,
    pub locked_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub lock_type: LockType,
    pub version: u32,
    /// Per-install id of the holder. Older versions don't write it and
    /// ignore it, so the display name stays the identity for their locks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockAction {
    Locked,
    Unlocked,
    ForceUnlocked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockHistoryEntry {
    pub file_id: String,
    pub action: LockAction,
    pub by: String,
    pub at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lock_type: Option<LockType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The lock TTLs Settings accepts, in hours.
pub const MIN_TTL_HOURS: i64 = 1;
pub const MAX_TTL_HOURS: i64 = 168;

impl LockFile {
    pub fn new_timed(
        file_id: impl Into<String>,
        locked_by: impl Into<String>,
        ttl_hours: i64,
    ) -> Self {
        let now = Utc::now();
        // The TTL range of Settings (1 h to 1 week). A value from an older or
        // hand-edited config must neither overflow the date nor make a lock
        // that is expired when it is made.
        let ttl_hours = ttl_hours.clamp(MIN_TTL_HOURS, MAX_TTL_HOURS);
        Self {
            file_id: file_id.into(),
            locked_by: locked_by.into(),
            locked_at: now,
            expires_at: Some(now + Duration::hours(ttl_hours)),
            lock_type: LockType::Timed,
            version: 1,
            owner_id: None,
        }
    }

    pub fn new_indefinite(file_id: impl Into<String>, locked_by: impl Into<String>) -> Self {
        Self {
            file_id: file_id.into(),
            locked_by: locked_by.into(),
            locked_at: Utc::now(),
            expires_at: None,
            lock_type: LockType::Indefinite,
            version: 1,
            owner_id: None,
        }
    }

    pub fn with_owner(mut self, owner_id: impl Into<String>) -> Self {
        self.owner_id = Some(owner_id.into());
        self
    }

    /// Check if the lock has expired. Includes a 5-minute grace period to
    /// absorb minor clock skew between machines in the workspace. A date so
    /// far in the future that the grace period overflows never expires.
    pub fn is_expired(&self) -> bool {
        match self.expires_at {
            Some(expires) => match expires.checked_add_signed(Duration::minutes(5)) {
                Some(limit) => Utc::now() > limit,
                None => false,
            },
            None => false,
        }
    }

    /// Whether this install holds the lock. A lock with an owner id matches
    /// only that id; a lock without one (older versions) matches the display
    /// name, as before.
    pub fn is_held_by(&self, owner_id: &str, display_name: &str) -> bool {
        match &self.owner_id {
            Some(id) => id == owner_id,
            None => self.locked_by == display_name,
        }
    }

    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self).map_err(|e| LockError::Serialization(e.to_string()))
    }

    pub fn from_json(json: &str) -> Result<Self> {
        serde_json::from_str(json).map_err(|e| LockError::Serialization(e.to_string()))
    }

    pub fn s3_key(&self) -> String {
        format!(".kerveros/locks/{}.lock", self.file_id)
    }
}

impl LockHistoryEntry {
    pub fn locked(lock: &LockFile) -> Self {
        Self {
            file_id: lock.file_id.clone(),
            action: LockAction::Locked,
            by: lock.locked_by.clone(),
            at: lock.locked_at,
            lock_type: Some(lock.lock_type.clone()),
            expires_at: lock.expires_at,
            reason: None,
        }
    }

    pub fn unlocked(file_id: impl Into<String>, by: impl Into<String>) -> Self {
        Self {
            file_id: file_id.into(),
            action: LockAction::Unlocked,
            by: by.into(),
            at: Utc::now(),
            lock_type: None,
            expires_at: None,
            reason: None,
        }
    }

    pub fn force_unlocked(
        file_id: impl Into<String>,
        by: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            file_id: file_id.into(),
            action: LockAction::ForceUnlocked,
            by: by.into(),
            at: Utc::now(),
            lock_type: None,
            expires_at: None,
            reason: Some(reason.into()),
        }
    }

    pub fn to_json_line(&self) -> Result<String> {
        serde_json::to_string(self).map_err(|e| LockError::Serialization(e.to_string()))
    }

    pub fn history_s3_key(file_id: &str) -> String {
        format!(".kerveros/lock-history/{}.jsonl", file_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_timed_lock_not_expired() {
        let lock = LockFile::new_timed("file-1", "alice", 2);
        assert!(
            !lock.is_expired(),
            "A freshly created timed lock must not be expired"
        );
        assert_eq!(lock.lock_type, LockType::Timed);
        assert!(lock.expires_at.is_some());
    }

    #[test]
    fn test_timed_lock_expired() {
        let mut lock = LockFile::new_timed("file-1", "alice", 1);
        // Force expires_at into the past
        lock.expires_at = Some(Utc::now() - Duration::hours(1));
        assert!(
            lock.is_expired(),
            "A lock with expires_at in the past must be expired"
        );
    }

    #[test]
    fn test_indefinite_lock_never_expires() {
        let lock = LockFile::new_indefinite("file-1", "bob");
        assert!(!lock.is_expired(), "An indefinite lock must never expire");
        assert_eq!(lock.lock_type, LockType::Indefinite);
        assert!(lock.expires_at.is_none());
    }

    #[test]
    fn test_lock_json_roundtrip() {
        let lock = LockFile::new_timed("file-42", "charlie", 4);
        let json = lock.to_json().unwrap();
        let restored = LockFile::from_json(&json).unwrap();
        assert_eq!(restored.file_id, lock.file_id);
        assert_eq!(restored.locked_by, lock.locked_by);
        assert_eq!(restored.lock_type, lock.lock_type);
        assert_eq!(restored.version, lock.version);
        assert_eq!(restored.expires_at, lock.expires_at);
    }

    #[test]
    fn far_future_expiry_does_not_overflow() {
        let json = r#"{"file_id":"abc","locked_by":"x","locked_at":"2026-01-01T00:00:00Z","expires_at":"+262142-12-31T23:59:59Z","lock_type":"timed","version":1}"#;
        let lock = LockFile::from_json(json).unwrap();
        assert!(!lock.is_expired());
    }

    #[test]
    fn owner_id_decides_who_holds_the_lock() {
        let mine = LockFile::new_indefinite("f", "Alice").with_owner("install-a");
        assert!(mine.is_held_by("install-a", "Renamed"));
        assert!(!mine.is_held_by("install-b", "Alice"));
        let legacy = LockFile::new_indefinite("f", "Alice");
        assert!(legacy.is_held_by("install-b", "Alice"));
        assert!(!legacy.to_json().unwrap().contains("owner_id"));
    }

    #[test]
    fn test_lock_s3_key() {
        let lock = LockFile::new_timed("abc-123", "alice", 1);
        assert_eq!(lock.s3_key(), ".kerveros/locks/abc-123.lock");
    }

    #[test]
    fn test_lock_history_entry_json() {
        let lock = LockFile::new_timed("file-1", "alice", 2);
        let entry = LockHistoryEntry::locked(&lock);
        let json_line = entry.to_json_line().unwrap();

        // Must be a single line (no newlines)
        assert!(
            !json_line.contains('\n'),
            "JSON line must not contain newlines"
        );

        // Must roundtrip
        let restored: LockHistoryEntry = serde_json::from_str(&json_line).unwrap();
        assert_eq!(restored.file_id, "file-1");
        assert!(restored.lock_type.is_some());
    }

    #[test]
    fn test_force_unlock_history_has_reason() {
        let entry = LockHistoryEntry::force_unlocked("file-1", "admin", "emergency release");
        let json_line = entry.to_json_line().unwrap();

        assert!(json_line.contains("emergency release"));
        assert_eq!(entry.reason, Some("emergency release".to_string()));

        // Regular unlock should have no reason
        let unlock = LockHistoryEntry::unlocked("file-1", "alice");
        let unlock_json = unlock.to_json_line().unwrap();
        assert!(
            !unlock_json.contains("reason"),
            "Regular unlock must not serialize reason field"
        );
    }

    #[test]
    fn test_history_s3_key() {
        let key = LockHistoryEntry::history_s3_key("file-99");
        assert_eq!(key, ".kerveros/lock-history/file-99.jsonl");
    }
}
