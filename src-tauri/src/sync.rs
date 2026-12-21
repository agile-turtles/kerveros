// SPDX-License-Identifier: GPL-3.0-or-later
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use chrono::Utc;
use futures::stream::{self, StreamExt};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};
use thiserror::Error;
use zeroize::Zeroize;

use crate::crypto::{self, CryptoError};
use crate::local::{self, CheckoutRecord, RecordStore};
use crate::locks::{LockFile, LockHistoryEntry, LockType};
use crate::manifest::{FileEntry, Manifest, ManifestError};
use crate::s3::{Capabilities, PutCond, S3Client, S3Error};

/// Concurrency limit for parallel S3 uploads.
const UPLOAD_CONCURRENCY: usize = 8;

/// Progress payload emitted as `"upload_progress"` Tauri event.
#[derive(Debug, Clone, Serialize)]
pub struct UploadProgress {
    pub completed: u32,
    pub total: u32,
    pub current_file: String,
    pub skipped: u32,
    pub failed: u32,
}

/// Per-file outcome from a batch upload. Returned via the
/// `upload_batch_outcome` Tauri event so the UI can show a state grid.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BatchEntryOutcome {
    /// The file was encrypted, uploaded and added to the manifest. Emitted only
    /// after the manifest commit succeeded.
    Uploaded {
        file_id: String,
        name: String,
        size: u64,
    },
    /// A file with the same content was already in the workspace manifest,
    /// either at the same name (true duplicate) or a different name. Skipped.
    SkippedDuplicate {
        file_id: String,
        name: String,
        existing_name: String,
    },
    /// A file with the same name (different content) was already in the target
    /// folder. Skipped to avoid silent overwrite. The user can rename and retry.
    SkippedNameConflict { name: String },
    /// The file was rejected before upload (size, name, etc.).
    Rejected { name: String, reason: String },
    /// An IO / encryption / S3 / manifest error occurred.
    Failed { name: String, reason: String },
}

/// Compute a deterministic, workspace-scoped content-addressed file id.
/// Same plaintext + same workspace key → same id, so re-uploading the same
/// flash drive produces no duplicates and supports resume after a crash.
fn content_addressed_id(master_key: &[u8; 32], plaintext: &[u8], collision_salt: u8) -> String {
    let mut hasher = Sha256::new();
    hasher.update(master_key);
    hasher.update(plaintext);
    if collision_salt != 0 {
        hasher.update([collision_salt]);
    }
    let digest = hasher.finalize();
    hex::encode(&digest[..6]) // 12 hex chars, matches the legacy UUID width
}

/// Fast pre-flight checksum used both for the manifest entry and for matching
/// against existing entries during the dedupe check.
fn plaintext_sha256(plaintext: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(plaintext);
    hex::encode(hasher.finalize())
}

/// Pick a file_id that is unique within the given manifest. Walks the salt
/// space when a 48-bit truncation collides with an existing entry that holds
/// different content. The returned id is either:
///   - an existing entry's id (idempotent re-upload — same checksum)
///   - a fresh id no entry currently uses
///
/// Returns `Err` only if all 256 salt values have been exhausted (collision
/// probability ~1e-67 — would mean the workspace contains 256 distinct
/// 48-bit-truncation collisions on the same starting bucket, which is well
/// beyond birthday-bound at any realistic workspace size).
fn unique_file_id_for(
    master_key: &[u8; 32],
    plaintext: &[u8],
    checksum_sha256: &str,
    manifest: &Manifest,
) -> Result<String> {
    for salt in 0u16..=255u16 {
        let candidate = content_addressed_id(master_key, plaintext, salt as u8);
        match manifest.files.get(&candidate) {
            Some(entry) if entry.checksum_sha256 == checksum_sha256 => {
                return Ok(candidate);
            }
            Some(_) => continue,
            None => return Ok(candidate),
        }
    }
    Err(SyncError::Other(
        "file_id collision space exhausted (this should be statistically impossible — please report)".to_string(),
    ))
}

/// Maximum file size that can be uploaded or checked in (100 MB). Files are
/// fully loaded into memory for encryption, so this prevents OOM situations.
const MAX_FILE_SIZE: u64 = 100 * 1024 * 1024;

/// Sanitise a folder name before it enters the manifest (upload / move).
/// Mirrors `create_folder`'s rules: the empty string means the workspace root
/// and is allowed; anything else must be a single path component with no
/// separators, traversal, or control chars.
fn sanitize_folder_name(folder: &str) -> std::result::Result<&str, SyncError> {
    if folder.is_empty() {
        return Ok(folder); // workspace root
    }
    if folder.contains('/') || folder.contains('\\') {
        return Err(SyncError::Other(
            "Invalid folder name: contains path separator".to_string(),
        ));
    }
    if folder.contains('\0') || folder.chars().any(|c| c.is_control()) {
        return Err(SyncError::Other(
            "Invalid folder name: contains invalid characters".to_string(),
        ));
    }
    if folder == "." || folder == ".." || folder.trim().is_empty() {
        return Err(SyncError::Other(
            "Invalid folder name: directory traversal".to_string(),
        ));
    }
    if folder.chars().count() > 100 {
        return Err(SyncError::Other(
            "Invalid folder name: too long (max 100 characters)".to_string(),
        ));
    }
    Ok(folder)
}

/// Verify a decrypted payload against the manifest's recorded checksum.
/// AEAD already authenticates every blob under the workspace key, but it
/// cannot detect *cross-file substitution*: two validly-encrypted blobs
/// swapped in the bucket both decrypt fine. Binding the plaintext back to
/// the manifest entry's checksum closes that hole.
fn verify_plaintext_checksum(
    plaintext: &[u8],
    expected_sha256: &str,
    name: &str,
) -> std::result::Result<(), SyncError> {
    let actual = plaintext_sha256(plaintext);
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(SyncError::Other(format!(
            "Integrity check failed for '{}': the file's content does not match the workspace record. \
             The stored data may have been tampered with or corrupted — do not trust this copy.",
            name
        )));
    }
    Ok(())
}

/// Ceiling for an encrypted blob we are willing to pull into memory: every
/// legitimate blob is MAX_FILE_SIZE plaintext + small ciphertext overhead,
/// so 2x is generous. Protects against a hostile/corrupted bucket serving a
/// multi-GB object that would OOM the desktop process.
const MAX_BLOB_BYTES: u64 = 2 * MAX_FILE_SIZE;

fn folder_label(folder: &str) -> String {
    if folder.is_empty() {
        "the root folder".to_string()
    } else {
        format!("folder '{}'", folder)
    }
}

/// A random 12-hex id for a checked-in version. Not content-addressed on
/// purpose: a check-in whose bytes equal another file's must stay a separate
/// entry.
fn random_file_id() -> String {
    hex::encode(&crypto::generate_salt()[..6])
}

fn too_large_msg() -> String {
    format!(
        "File exceeds maximum size of {} MB",
        MAX_FILE_SIZE / (1024 * 1024)
    )
}

// ---------------------------------------------------------------------------
// Error
// ---------------------------------------------------------------------------

#[derive(Error, Debug)]
pub enum SyncError {
    #[error("S3 error: {0}")]
    S3(#[from] S3Error),
    #[error("Crypto error: {0}")]
    Crypto(#[from] CryptoError),
    #[error("Manifest error: {0}")]
    Manifest(#[from] ManifestError),
    #[error("Lock error: {0}")]
    Lock(#[from] crate::locks::LockError),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Manifest could not be decrypted. This may mean the passphrase is wrong or the data is corrupted.")]
    ManifestDecryptionFailed,
    /// The manifest changed between our read and our conditional write.
    #[error("The workspace changed during the update.")]
    ManifestChanged,
    /// F1: the bucket's manifest is older than one this computer has seen.
    #[error("Manifest rollback: the bucket's file list is at revision {got}, but this computer already saw revision {seen}. Kerveros changes nothing until this is resolved.")]
    ManifestRollback { seen: u64, got: u64 },
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, SyncError>;

const MANIFEST_MISSING_MSG: &str =
    "The workspace's file list (.kerveros/manifest.enc) is missing from the bucket, \
     but encrypted files are still there. Kerveros will not start an empty list over them. \
     Restore the file list from a bucket backup or version history.";

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct SyncConfig {
    pub display_name: String,
    /// Per-install id written into lock files (see `LockFile::owner_id`).
    pub owner_id: String,
    pub default_lock_type: LockType,
    pub default_ttl_hours: i64,
    pub local_cache_dir: PathBuf,
    /// This computer's own state that must not follow the workspace folder
    /// (a user's choice, maybe inside a sync tool's folder): the manifest
    /// revision marks. `~/.kerveros` in the app.
    pub state_dir: PathBuf,
}

// ---------------------------------------------------------------------------
// FileStatus / FileInfo  (for UI)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status")]
pub enum FileStatus {
    Available,
    LockedByYou {
        locked_at: String,
        expires_at: Option<String>,
        lock_type: String,
        /// The lock passed its expiry but nobody took it over yet. Save &
        /// Release still works.
        expired: bool,
    },
    LockedByOther {
        locked_by: String,
        locked_at: String,
        expires_at: Option<String>,
        lock_type: String,
    },
    LockedExpired {
        locked_by: String,
        locked_at: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct FileInfo {
    pub file_id: String,
    pub name: String,
    pub folder: String,
    pub size: u64,
    pub uploaded_by: String,
    pub uploaded_at: String,
    pub version: u32,
    #[serde(flatten)]
    pub status: FileStatus,
}

/// Result of a checkout.
#[derive(Debug, Clone, Serialize)]
pub struct CheckoutResult {
    /// The local file to edit.
    pub path: PathBuf,
    /// Set when this computer already held edits of an older version: they
    /// stay in this file, and `path` holds the current version.
    pub kept_copy: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkippedFile {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct BackupReport {
    pub saved: Vec<String>,
    pub skipped: Vec<SkippedFile>,
}

/// The result of a check-in: the new version's id, and the local copy when
/// it changed again during the upload (kept, with a record of the new
/// version, so Edit continues it).
#[derive(Debug, Clone, Serialize)]
pub struct CheckinResult {
    pub file_id: String,
    pub kept_edits: Option<PathBuf>,
}

/// What a manifest mutation decided: write the new manifest, or leave the
/// bucket alone.
enum Commit<T> {
    Write(T),
    Skip(T),
}

/// The cancel flag of the batch the user watches. It lives outside the
/// engine's RwLock so Cancel works while a settings save waits for the lock.
pub type CancelHandle = Arc<std::sync::Mutex<Option<Arc<AtomicBool>>>>;

pub fn cancel_batch(handle: &CancelHandle) {
    if let Some(flag) = handle.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        flag.store(true, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// S3 key helpers
// ---------------------------------------------------------------------------

const MANIFEST_KEY: &str = ".kerveros/manifest.enc";
/// Written when a 2.0 client takes over a 1.2.0 `manifest.lock` (Y7).
const LEGACY_TAKEOVER_KEY: &str = ".kerveros/legacy-lock-takeover";
/// After a 1.2.0 takeover, no blob is deleted for this long (provider time).
const LEGACY_TAKEOVER_GRACE_SECS: i64 = 24 * 60 * 60;
/// `v` in a 2.0 `manifest.lock` body; 1.2.0 writes none.
const MANIFEST_LOCK_FORMAT: u64 = 2;
const LOCKS_PREFIX: &str = ".kerveros/locks/";

fn file_data_key(file_id: &str) -> String {
    format!(".kerveros/files/{}", file_id)
}

/// A lock record, or None when the bytes are not one.
fn parse_lock(data: &[u8]) -> Option<LockFile> {
    std::str::from_utf8(data)
        .ok()
        .and_then(|s| LockFile::from_json(s).ok())
}

const DAMAGED_LOCK: &str =
    "The lock record of this file is damaged. Use Break lock to clear it, then try again.";

fn lock_key(file_id: &str) -> String {
    format!("{}{}.lock", LOCKS_PREFIX, file_id)
}

fn history_key(file_id: &str) -> String {
    LockHistoryEntry::history_s3_key(file_id)
}

fn check_id(file_id: &str) -> Result<()> {
    local::check_file_id(file_id).map_err(SyncError::Other)
}

// ---------------------------------------------------------------------------
// SyncEngine
// ---------------------------------------------------------------------------

pub struct SyncEngine {
    s3: S3Client,
    master_key: [u8; 32],
    /// Interior lock so a settings change needs only shared access to the
    /// engine and never waits for a running batch.
    config: std::sync::RwLock<SyncConfig>,
    /// Cached manifest with its S3 ETag for conditional fetching.
    manifest_cache: tokio::sync::Mutex<Option<(Manifest, String)>>,
    /// Serialises this process's manifest commits.
    manifest_write_lock: tokio::sync::Mutex<()>,
    /// When this process took `manifest.lock` (None when it holds none).
    /// Nothing renews the lock, and teammates take it over after 30 s, so
    /// work that relies on it checks `lock_is_fresh` first.
    /// When this process took `manifest.lock`, and whether it took over a
    /// stale lock to get it. Set and cleared by each `with_manifest_lock`.
    lock_taken_at: std::sync::Mutex<Option<(std::time::Instant, bool)>>,
    batch_cancel: CancelHandle,
    /// Names this workspace in the local revision marks (F1). Derived from
    /// the master key, so a recreated workspace (new salt) starts over.
    revision_key: String,
    /// Serialises reads and writes of the local revision mark.
    revision_lock: tokio::sync::Mutex<()>,
    /// The ETag of the last manifest refused as a rollback: the same object
    /// is refused again at once, without the rereads.
    refused_etag: std::sync::Mutex<Option<String>>,
}

impl SyncEngine {
    pub fn new(s3: S3Client, master_key: [u8; 32], config: SyncConfig) -> Self {
        let mut h = Sha256::new();
        h.update(b"kerveros manifest revision mark");
        h.update(master_key);
        let revision_key = hex::encode(&h.finalize()[..8]);
        Self {
            s3,
            master_key,
            config: std::sync::RwLock::new(config),
            manifest_cache: tokio::sync::Mutex::new(None),
            manifest_write_lock: tokio::sync::Mutex::new(()),
            lock_taken_at: std::sync::Mutex::new(None),
            batch_cancel: Arc::new(std::sync::Mutex::new(None)),
            revision_key,
            revision_lock: tokio::sync::Mutex::new(()),
            refused_etag: std::sync::Mutex::new(None),
        }
    }

    /// Share the app-wide cancel handle with this engine.
    pub fn with_cancel_handle(mut self, handle: CancelHandle) -> Self {
        self.batch_cancel = handle;
        self
    }

    /// Start a batch: its cancel flag is the one Cancel reaches from now on,
    /// before the folder walk, so a click during "Preparing…" counts.
    fn start_batch(&self) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        *self.batch_cancel.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&flag));
        flag
    }

    /// Signal the most-recently-started batch upload to stop after the
    /// in-flight files complete. Older concurrent batches are not affected.
    pub async fn cancel_upload(&self) {
        cancel_batch(&self.batch_cancel);
    }

    pub fn capabilities(&self) -> Capabilities {
        self.s3.capabilities()
    }

    /// The local workspace folder (checkouts and read-only copies).
    pub fn workspace_dir(&self) -> PathBuf {
        self.cfg().local_cache_dir
    }

    fn cfg(&self) -> SyncConfig {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn holds(&self, lock: &LockFile) -> bool {
        let c = self.cfg();
        lock.is_held_by(&c.owner_id, &c.display_name)
    }

    // -- manifest ------------------------------------------------------------

    async fn fetch_manifest(&self) -> Result<Manifest> {
        Ok(self.fetch_manifest_tagged(false).await?.0)
    }

    /// The manifest, its ETag (None when the provider sends none) and whether
    /// it exists. A missing manifest counts as a new, empty workspace only
    /// when the bucket holds no file blobs; otherwise it is an error, because
    /// an empty list over real data would let GC delete everything.
    async fn fetch_manifest_tagged(&self, fresh: bool) -> Result<(Manifest, Option<String>, bool)> {
        let mut cache = self.manifest_cache.lock().await;
        let cached_etag = if fresh {
            None
        } else {
            cache.as_ref().map(|(_, etag)| etag.clone())
        };

        match self
            .s3
            .get_object_if_changed(MANIFEST_KEY, cached_etag.as_deref())
            .await
        {
            Ok(Some((encrypted, etag))) => match Manifest::decrypt(&encrypted, &self.master_key) {
                Ok(manifest) => {
                    let (manifest, etag) = match self.check_revision(manifest, etag).await {
                        Ok(checked) => checked,
                        Err(e) => {
                            *cache = None;
                            return Err(e);
                        }
                    };
                    *cache = etag.clone().map(|e| (manifest.clone(), e));
                    Ok((manifest, etag, true))
                }
                Err(_) => {
                    *cache = None;
                    Err(SyncError::ManifestDecryptionFailed)
                }
            },
            Ok(None) => match cache.as_ref() {
                Some((manifest, etag)) => Ok((manifest.clone(), Some(etag.clone()), true)),
                None => Err(SyncError::Other(
                    "S3 returned 304 but no cached manifest available".to_string(),
                )),
            },
            Err(S3Error::NotFound(_)) => {
                *cache = None;
                drop(cache);
                if self.s3.any_object_with_prefix(".kerveros/files/").await? {
                    return Err(SyncError::Other(MANIFEST_MISSING_MSG.to_string()));
                }
                Ok((Manifest::new(crypto::generate_salt()), None, false))
            }
            Err(e) => Err(e.into()),
        }
    }

    fn revision_marks(&self) -> local::RevisionMarks {
        local::RevisionMarks::new(&self.cfg().state_dir)
    }

    /// F1: refuse a manifest older than one this computer has seen (a
    /// replayed old copy would hide newer files, and GC would then delete
    /// their blobs). A lower revision is read again a few times first: on a
    /// provider that is only eventually consistent between regions (Tigris
    /// by default) a read can briefly return the previous version. Nothing is
    /// cached on a refusal, so every later fetch checks again.
    async fn check_revision(
        &self,
        mut manifest: Manifest,
        mut etag: Option<String>,
    ) -> Result<(Manifest, Option<String>)> {
        let _mark = self.revision_lock.lock().await;
        let marks = self.revision_marks();
        let seen = marks.get(&self.revision_key).await;
        let refused = || {
            self.refused_etag
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        };
        let mut delay = std::time::Duration::from_millis(500);
        let mut rereads = 0;
        while manifest.revision() < seen {
            if rereads == 3 || (etag.is_some() && etag == refused()) {
                *self.refused_etag.lock().unwrap_or_else(|e| e.into_inner()) = etag;
                return Err(SyncError::ManifestRollback {
                    seen,
                    got: manifest.revision(),
                });
            }
            rereads += 1;
            tokio::time::sleep(delay).await;
            delay *= 2;
            let (bytes, tag) = self
                .s3
                .get_object_if_changed(MANIFEST_KEY, None)
                .await?
                .ok_or_else(|| SyncError::Other("The file list could not be read.".into()))?;
            manifest = Manifest::decrypt(&bytes, &self.master_key)
                .map_err(|_| SyncError::ManifestDecryptionFailed)?;
            etag = tag;
        }
        if manifest.revision() > seen {
            // A failed write only weakens the check; it must not stop work.
            if let Err(e) = marks.raise(&self.revision_key, manifest.revision()).await {
                eprintln!("[kerveros] could not save the manifest revision: {e}");
            }
        }
        Ok((manifest, etag))
    }

    /// Record the revision of a manifest this process just wrote.
    async fn note_revision(&self, revision: u64) {
        let _mark = self.revision_lock.lock().await;
        if let Err(e) = self
            .revision_marks()
            .raise(&self.revision_key, revision)
            .await
        {
            eprintln!("[kerveros] could not save the manifest revision: {e}");
        }
    }

    /// After a deliberate restore of an older bucket copy: write the bucket's
    /// current file list back unchanged, with a revision above this
    /// computer's mark. So a later replay of the newer, abandoned list is
    /// still refused, and teammates see a higher revision, not a rollback.
    /// Only the list that was refused is accepted: when the bucket now holds
    /// another one, this fails and the next refresh shows the new state.
    pub async fn accept_current_manifest(&self) -> Result<()> {
        self.with_manifest_lock(async {
            let (bytes, etag) = self
                .s3
                .get_object_if_changed(MANIFEST_KEY, None)
                .await?
                .ok_or_else(|| SyncError::Other("The file list could not be read.".into()))?;
            let mut manifest = Manifest::decrypt(&bytes, &self.master_key)
                .map_err(|_| SyncError::ManifestDecryptionFailed)?;
            let seen = {
                let _mark = self.revision_lock.lock().await;
                self.revision_marks().get(&self.revision_key).await
            };
            if manifest.revision() >= seen {
                // The newer list came back: nothing to accept.
                self.invalidate_manifest_cache().await;
                return Ok(());
            }
            let refused = self
                .refused_etag
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if refused.is_some() && etag != refused {
                return Err(SyncError::ManifestChanged);
            }
            // Y1: the next epoch, not `+ 1`: a teammate may have written
            // above this computer's mark on the list being abandoned. The
            // provider's clock (seconds) keeps accepts on two computers that
            // never saw each other's lists in separate epochs; without it,
            // the count alone still holds for one computer.
            let now_secs = self
                .s3
                .server_now()
                .await
                .map(|t| u64::try_from(t.timestamp()).unwrap_or(0))
                .unwrap_or(0);
            let revision = Manifest::next_epoch(seen.max(manifest.revision()), now_secs);
            manifest.set_revision(revision);
            self.put_manifest(&manifest, etag.as_deref(), true).await?;
            self.note_revision(revision).await;
            Ok(())
        })
        .await
    }

    /// A new workspace gets its (empty) manifest before the first blob is
    /// written. From then on, blobs without a manifest always mean a lost
    /// manifest, which `fetch_manifest_tagged` refuses to paper over.
    async fn ensure_manifest_exists(&self) -> Result<Manifest> {
        let (manifest, _, exists) = self.fetch_manifest_tagged(false).await?;
        if exists {
            return Ok(manifest);
        }
        self.commit_manifest(|m| Ok(Commit::Write(m.clone()))).await
    }

    async fn invalidate_manifest_cache(&self) {
        let mut cache = self.manifest_cache.lock().await;
        *cache = None;
    }

    /// Conditional manifest write: `If-Match` on the ETag we read, or
    /// `If-None-Match` for a new manifest. Returns `ManifestChanged` when
    /// another writer got there first.
    async fn put_manifest(
        &self,
        manifest: &Manifest,
        etag: Option<&str>,
        exists: bool,
    ) -> Result<()> {
        let encrypted = manifest.encrypt(&self.master_key)?;
        let cond = match (etag, exists) {
            (Some(tag), _) => PutCond::IfMatch(tag),
            (None, false) => PutCond::IfNoneMatch,
            (None, true) => PutCond::None, // the provider sends no ETag
        };
        let res = self
            .s3
            .put_object_cond(MANIFEST_KEY, encrypted.clone(), cond)
            .await;
        self.invalidate_manifest_cache().await;
        match res {
            Ok(_) => Ok(()),
            Err(S3Error::Conflict) => match self.s3.get_object(MANIFEST_KEY).await {
                // Our own retried write landed; only its response was lost.
                Ok(now) if now == encrypted => Ok(()),
                _ => Err(SyncError::ManifestChanged),
            },
            Err(e) => Err(e.into()),
        }
    }

    /// Run `work` while this process holds its commit mutex and
    /// `manifest.lock` (which 1.2.0 clients also respect). Every manifest
    /// write, every blob delete and the blob checks before a commit run in
    /// here, so a delete and a commit that needs the same blob never overlap.
    async fn with_manifest_lock<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        let _guard = self.manifest_write_lock.lock().await;
        let (token, took_over) = self.acquire_manifest_s3_lock().await?;
        self.set_lock_taken(Some((std::time::Instant::now(), took_over)));
        let result = work.await;
        self.set_lock_taken(None);
        self.release_manifest_s3_lock(&token).await;
        result
    }

    fn set_lock_taken(&self, at: Option<(std::time::Instant, bool)>) {
        *self.lock_taken_at.lock().unwrap_or_else(|e| e.into_inner()) = at;
    }

    /// True while this process's `manifest.lock` is young enough that no
    /// teammate can take it over as stale (half the 30 s TTL, measured on
    /// this computer's monotonic clock). Blob deletes and pre-commit blob
    /// checks run only then; a skipped delete leaves the blob to GC.
    fn lock_is_fresh(&self) -> bool {
        self.lock_taken_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|(t, _)| t.elapsed() < std::time::Duration::from_secs(15))
    }

    /// Y7: blobs may be deleted only under a fresh lock that was not taken
    /// over. A stale lock can belong to a 1.2.0 client that is still
    /// running: it saves the list it read before, with no condition, and
    /// that list can point at the blob a delete would remove. Skipped
    /// deletes leave the blob to GC.
    fn may_delete_blobs(&self) -> bool {
        self.lock_is_fresh()
            && !self
                .lock_taken_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|(_, took_over)| took_over)
    }

    /// `may_delete_blobs`, and no 2.0 client took over a 1.2.0
    /// `manifest.lock` in the last 24 h by the provider's clock (Y7). That
    /// 1.2.0 client may still save the list it read, so for that time no
    /// call on any computer deletes a blob; GC removes them later. Any
    /// failed check counts as "not allowed".
    async fn blob_deletes_allowed(&self) -> bool {
        if !self.may_delete_blobs() {
            return false;
        }
        let recent = match self.s3.head_object(LEGACY_TAKEOVER_KEY).await {
            Ok(None) => false,
            Ok(Some((_, Some(written)))) => match self.s3.server_now().await {
                Ok(now) => now - written <= chrono::Duration::seconds(LEGACY_TAKEOVER_GRACE_SECS),
                Err(_) => true,
            },
            _ => true,
        };
        !recent && self.may_delete_blobs()
    }

    /// Read, change and write the manifest; the caller holds the manifest
    /// lock. Writes with `If-Match`, re-reading and re-applying `f` when
    /// another writer changed the manifest meanwhile. `f` must be free of
    /// side effects: it can run more than once.
    async fn commit_locked<T>(
        &self,
        mut f: impl FnMut(&mut Manifest) -> Result<Commit<T>>,
    ) -> Result<T> {
        for _ in 0..5 {
            let (mut manifest, etag, exists) = self.fetch_manifest_tagged(true).await?;
            match f(&mut manifest)? {
                Commit::Skip(out) => return Ok(out),
                Commit::Write(out) => {
                    // Every write raises the revision (F1), the first one too.
                    // A new manifest (an emptied bucket) starts above this
                    // computer's mark, so it does not read as a rollback.
                    let base = if exists {
                        manifest.revision()
                    } else {
                        self.revision_marks().get(&self.revision_key).await
                    };
                    let revision = base.saturating_add(1);
                    manifest.set_revision(revision);
                    match self.put_manifest(&manifest, etag.as_deref(), exists).await {
                        Ok(()) => {
                            self.note_revision(revision).await;
                            return Ok(out);
                        }
                        Err(SyncError::ManifestChanged) => continue,
                        Err(e) => return Err(e),
                    }
                }
            }
        }
        Err(SyncError::Other(
            "The workspace kept changing during the update. Please try again.".to_string(),
        ))
    }

    async fn commit_manifest<T>(
        &self,
        f: impl FnMut(&mut Manifest) -> Result<Commit<T>>,
    ) -> Result<T> {
        self.with_manifest_lock(self.commit_locked(f)).await
    }

    /// The blobs in `ids` that are not in the bucket (a failed check counts
    /// as missing). Called under the manifest lock before a commit: a
    /// teammate's delete of the same content can remove a blob after our
    /// upload wrote it.
    async fn missing_blobs(&self, ids: Vec<String>) -> std::collections::HashSet<String> {
        stream::iter(ids)
            .map(|id| async move {
                match self.s3.object_exists(&file_data_key(&id)).await {
                    Ok(true) => None,
                    _ => Some(id),
                }
            })
            .buffer_unordered(32)
            .filter_map(|x| async move { x })
            .collect()
            .await
    }

    // -- manifest lock (shared with 1.2.0 clients) --------------------------

    const MANIFEST_LOCK_KEY: &'static str = ".kerveros/manifest.lock";
    const MANIFEST_LOCK_TTL_SECS: i64 = 30;
    const MANIFEST_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

    /// Take `manifest.lock`, waiting with backoff while a teammate holds it.
    /// A lock is stale when the provider's clock says it was written more than
    /// the TTL ago; no computer's own clock is used. A stale lock is replaced
    /// with `If-Match`, so two clients cannot both take it over. The manifest
    /// write itself is conditional, so a lock taken over by mistake can delay
    /// a commit but never lose one.
    /// Returns the lock's token, and true when a stale lock was taken over.
    async fn acquire_manifest_s3_lock(&self) -> Result<(String, bool)> {
        let token = uuid::Uuid::new_v4().to_string();
        let display_name = self.cfg().display_name;
        // Built at each attempt: 1.2.0 judges the lock stale by `locked_at`
        // (on its own clock), so it must be the time the lock is won, not
        // the time the wait began (Y7). `v` marks a 2.0 lock.
        let body = || {
            serde_json::to_vec(&serde_json::json!({
                "locked_by": display_name,
                "locked_at": Utc::now().to_rfc3339(),
                "token": token,
                "v": MANIFEST_LOCK_FORMAT,
            }))
            .map_err(|e| SyncError::Other(e.to_string()))
        };
        let field = |data: &[u8], name: &str| {
            serde_json::from_slice::<serde_json::Value>(data)
                .ok()
                .map(|v| v[name].clone())
        };
        let is_ours =
            |data: &[u8]| field(data, "token").is_some_and(|t| t.as_str() == Some(token.as_str()));
        // Set before a takeover PUT and kept: when its answer is lost, the
        // next pass finds our own lock, and that is still a takeover.
        let mut took_over = false;

        let deadline = std::time::Instant::now() + Self::MANIFEST_LOCK_WAIT;
        let mut delay_ms: u64 = 150;
        let mut last_err: Option<SyncError> = None;
        loop {
            let lock_bytes = body()?;
            match self
                .s3
                .put_object_cond(
                    Self::MANIFEST_LOCK_KEY,
                    lock_bytes.clone(),
                    PutCond::IfNoneMatch,
                )
                .await
            {
                Ok(_) => return Ok((token, took_over)),
                Err(S3Error::Conflict) => {
                    match self.s3.get_object_tagged(Self::MANIFEST_LOCK_KEY).await {
                        Ok((data, _)) if is_ours(&data) => return Ok((token, took_over)),
                        Ok((data, etag)) => {
                            let legacy = field(&data, "v").and_then(|v| v.as_u64())
                                != Some(MANIFEST_LOCK_FORMAT);
                            // A stale 1.2.0 holder may still save the list it
                            // read: tell every 2.0 client before the takeover.
                            if self.manifest_lock_is_stale().await
                                && (!legacy || self.mark_legacy_takeover(&mut last_err).await)
                            {
                                took_over = true;
                                let cond = match etag.as_deref() {
                                    Some(tag) => PutCond::IfMatch(tag),
                                    None => PutCond::None,
                                };
                                match self
                                    .s3
                                    .put_object_cond(
                                        Self::MANIFEST_LOCK_KEY,
                                        lock_bytes.clone(),
                                        cond,
                                    )
                                    .await
                                {
                                    Ok(_) => {
                                        if self.manifest_lock_token_is(&token).await {
                                            return Ok((token, took_over));
                                        }
                                    }
                                    Err(S3Error::Conflict) => {}
                                    Err(e) => last_err = Some(e.into()),
                                }
                            }
                        }
                        // Released between our write and our read: try again now.
                        Err(S3Error::NotFound(_)) => {}
                        Err(e) => last_err = Some(e.into()),
                    }
                }
                Err(e) => last_err = Some(e.into()),
            }
            if std::time::Instant::now() >= deadline {
                return Err(last_err.unwrap_or_else(|| {
                    SyncError::Other(
                        "Another user is updating the workspace. Please try again in a moment."
                            .to_string(),
                    )
                }));
            }
            let jitter = u64::from(crypto::generate_salt()[0]);
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms + jitter)).await;
            delay_ms = (delay_ms * 2).min(2000);
        }
    }

    /// Record, with the provider's time, that a 1.2.0 `manifest.lock` is
    /// being taken over (see `blob_deletes_allowed`). False when the write
    /// failed: then no takeover happens.
    async fn mark_legacy_takeover(&self, last_err: &mut Option<SyncError>) -> bool {
        match self
            .s3
            .put_object(LEGACY_TAKEOVER_KEY, b"{}".to_vec(), false)
            .await
        {
            Ok(()) => true,
            Err(e) => {
                *last_err = Some(e.into());
                false
            }
        }
    }

    async fn manifest_lock_is_stale(&self) -> bool {
        let ttl = chrono::Duration::seconds(Self::MANIFEST_LOCK_TTL_SECS);
        let written = match self.s3.head_object(Self::MANIFEST_LOCK_KEY).await {
            Ok(Some((_, Some(lm)))) => lm,
            Ok(Some((_, None))) | Ok(None) => return true,
            Err(_) => return false,
        };
        match self.s3.server_now().await {
            Ok(now) => now - written > ttl,
            Err(_) => false,
        }
    }

    async fn manifest_lock_token_is(&self, token: &str) -> bool {
        for attempt in 0..3 {
            match self.s3.get_object(Self::MANIFEST_LOCK_KEY).await {
                Ok(data) => {
                    return serde_json::from_slice::<serde_json::Value>(&data)
                        .ok()
                        .and_then(|v| v["token"].as_str().map(|t| t == token))
                        .unwrap_or(false)
                }
                Err(_) if attempt < 2 => {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await
                }
                Err(_) => return false,
            }
        }
        false
    }

    /// Release the manifest lock, but only if it still carries our token.
    async fn release_manifest_s3_lock(&self, our_token: &str) {
        if let Ok((data, etag)) = self.s3.get_object_tagged(Self::MANIFEST_LOCK_KEY).await {
            let ours = serde_json::from_slice::<serde_json::Value>(&data)
                .ok()
                .and_then(|v| v["token"].as_str().map(|t| t == our_token))
                .unwrap_or(false);
            if ours {
                let _ = match etag {
                    Some(tag) => {
                        self.s3
                            .delete_object_if_match(Self::MANIFEST_LOCK_KEY, &tag)
                            .await
                    }
                    None => self.s3.delete_object(Self::MANIFEST_LOCK_KEY).await,
                };
            }
        }
    }

    // -- file locks ----------------------------------------------------------

    fn new_lock(&self, file_id: &str, lock_type: LockType) -> LockFile {
        let c = self.cfg();
        let lock = match lock_type {
            LockType::Timed => LockFile::new_timed(file_id, &c.display_name, c.default_ttl_hours),
            LockType::Indefinite => LockFile::new_indefinite(file_id, &c.display_name),
        };
        lock.with_owner(c.owner_id)
    }

    /// The current lock with its ETag. A lock object that does not parse is
    /// an error: the app cannot tell who holds it.
    async fn read_lock(&self, file_id: &str) -> Result<Option<(LockFile, Option<String>)>> {
        match self.s3.get_lock_tagged(&lock_key(file_id)).await {
            Ok((data, etag)) => match parse_lock(&data) {
                Some(lock) => Ok(Some((lock, etag))),
                None => Err(SyncError::Other(DAMAGED_LOCK.to_string())),
            },
            Err(S3Error::NotFound(_)) => Ok(None),
            Err(S3Error::TooLarge(..)) => Err(SyncError::Other(DAMAGED_LOCK.to_string())),
            Err(e) => Err(e.into()),
        }
    }

    /// Create our lock. An existing lock that is ours, or that expired, is
    /// replaced with `If-Match`, so a lock that changed meanwhile is never
    /// overwritten. Returns true when a lock of ours already existed.
    async fn acquire_file_lock(&self, file_id: &str, lock: &LockFile) -> Result<bool> {
        let key = lock_key(file_id);
        let bytes = lock.to_json()?.into_bytes();
        for _ in 0..4 {
            match self
                .s3
                .put_object_cond(&key, bytes.clone(), PutCond::IfNoneMatch)
                .await
            {
                Ok(_) => return Ok(false),
                Err(S3Error::Conflict) => {}
                Err(e) => return Err(e.into()),
            }
            let (raw, etag) = match self.s3.get_lock_tagged(&key).await {
                Ok(found) => found,
                Err(S3Error::NotFound(_)) => continue,
                Err(S3Error::TooLarge(..)) => {
                    return Err(SyncError::Other(DAMAGED_LOCK.to_string()))
                }
                Err(e) => return Err(e.into()),
            };
            // Our own retried write landed; only its response was lost.
            if raw == bytes {
                return Ok(false);
            }
            let existing =
                parse_lock(&raw).ok_or_else(|| SyncError::Other(DAMAGED_LOCK.to_string()))?;
            let ours = self.holds(&existing);
            if !ours && !existing.is_expired() {
                return Err(SyncError::Other(format!(
                    "File is locked by {}",
                    existing.locked_by
                )));
            }
            let cond = match etag.as_deref() {
                Some(tag) => PutCond::IfMatch(tag),
                None => PutCond::None,
            };
            match self.s3.put_object_cond(&key, bytes.clone(), cond).await {
                Ok(_) => {
                    if !ours {
                        let by = self.cfg().display_name;
                        self.record_history(
                            file_id,
                            &LockHistoryEntry::force_unlocked(
                                file_id,
                                &by,
                                format!("lock of {} expired", existing.locked_by),
                            ),
                        )
                        .await;
                    }
                    return Ok(ours);
                }
                Err(S3Error::Conflict) => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Err(SyncError::Other(
            "The lock kept changing. Please try again.".to_string(),
        ))
    }

    /// Delete the lock if it is ours. Returns true when a lock was released.
    async fn release_file_lock(&self, file_id: &str) -> Result<bool> {
        match self.read_lock(file_id).await {
            Ok(Some((lock, etag))) if self.holds(&lock) => {
                match etag {
                    Some(tag) => match self
                        .s3
                        .delete_object_if_match(&lock_key(file_id), &tag)
                        .await
                    {
                        Ok(()) | Err(S3Error::Conflict) => {}
                        Err(e) => return Err(e.into()),
                    },
                    None => self.s3.delete_object(&lock_key(file_id)).await?,
                }
                Ok(true)
            }
            Ok(_) => Ok(false),
            Err(e) => Err(e),
        }
    }

    async fn record_history(&self, file_id: &str, entry: &LockHistoryEntry) {
        if let Ok(line) = entry.to_json_line() {
            if let Err(e) = self.s3.append_line(&history_key(file_id), &line).await {
                eprintln!("[kerveros] could not record history for {}: {}", file_id, e);
            }
        }
    }

    /// Move the history to a file's new id after a check-in.
    async fn move_history(&self, old_id: &str, new_id: &str) {
        if let Ok(data) = self.s3.get_object(&history_key(old_id)).await {
            if self
                .s3
                .put_object(&history_key(new_id), data, false)
                .await
                .is_ok()
            {
                let _ = self.s3.delete_object(&history_key(old_id)).await;
            }
        }
    }

    // -- local copies --------------------------------------------------------

    fn records(&self) -> RecordStore {
        RecordStore::new(&self.cfg().local_cache_dir)
    }

    async fn load_record(&self, file_id: &str, name: Option<&str>) -> Option<CheckoutRecord> {
        let ws = self.cfg().local_cache_dir;
        RecordStore::new(&ws).load(file_id, name, &ws).await
    }

    /// Delete the local plaintext of a checkout, but only a file inside the
    /// workspace folder: the record is the only source of the path.
    /// True when the checked-in local file no longer holds `uploaded` (the
    /// checksum check-in read): an editor saved it again meanwhile. A file
    /// that cannot be read but exists counts as changed.
    async fn local_copy_changed(&self, rec: &CheckoutRecord, uploaded: &str) -> bool {
        match local::read_capped(&rec.local_path, MAX_FILE_SIZE).await {
            Ok(now) => !plaintext_sha256(&now).eq_ignore_ascii_case(uploaded),
            Err(_) => rec.local_path.exists(),
        }
    }

    async fn remove_local_copy(&self, rec: &CheckoutRecord) {
        let ws = self.cfg().local_cache_dir;
        if local::is_checkout_path(&ws, &rec.local_path) {
            let _ = tokio::fs::remove_file(&rec.local_path).await;
        }
    }

    /// Download, decrypt and verify a file's current version.
    async fn download_verified(&self, file_id: &str, entry: &FileEntry) -> Result<Vec<u8>> {
        let encrypted = self
            .s3
            .get_blob(&file_data_key(file_id), MAX_BLOB_BYTES)
            .await?;
        let plaintext = crypto::decrypt_file(&encrypted, &self.master_key)?;
        verify_plaintext_checksum(&plaintext, &entry.checksum_sha256, &entry.name)?;
        Ok(plaintext)
    }

    // -- public API --------------------------------------------------------

    /// List all files in the manifest together with their current lock status.
    /// Lock files are fetched concurrently. Expired locks are left in place:
    /// the next checkout replaces them with `If-Match` and logs it.
    pub async fn list_files(&self) -> Result<Vec<FileInfo>> {
        let (manifest_res, lock_keys_res) =
            tokio::join!(self.fetch_manifest(), self.s3.list_objects(LOCKS_PREFIX));
        let manifest = manifest_res?;
        let lock_keys = lock_keys_res?;

        // Each lock is parsed as it arrives, so only parsed records are kept,
        // never the raw bodies.
        const LOCK_FETCH_CONCURRENCY: usize = 32;
        let lock_results: Vec<(String, std::result::Result<Option<LockFile>, S3Error>)> =
            stream::iter(lock_keys.iter().cloned())
                .map(|key| async move {
                    let r = self
                        .s3
                        .get_lock_tagged(&key)
                        .await
                        .map(|(data, _)| parse_lock(&data));
                    (key, r)
                })
                .buffer_unordered(LOCK_FETCH_CONCURRENCY)
                .collect()
                .await;

        let mut locks = std::collections::HashMap::new();
        for (key, result) in lock_results {
            // The key, not the body, says which file a lock belongs to.
            let Some(file_id) = key
                .strip_prefix(LOCKS_PREFIX)
                .and_then(|k| k.strip_suffix(".lock"))
            else {
                continue;
            };
            match result {
                Ok(Some(lock)) => {
                    locks.insert(file_id.to_string(), lock);
                }
                Ok(None) | Err(S3Error::TooLarge(..)) => {
                    eprintln!("[kerveros] Warning: unreadable lock file at {}", key)
                }
                Err(_) => {}
            }
        }

        let cfg = self.cfg();
        let mut result = Vec::with_capacity(manifest.files.len());
        for (file_id, entry) in &manifest.files {
            if local::check_file_id(file_id).is_err() {
                eprintln!("[kerveros] Skipping a manifest entry with an invalid id");
                continue;
            }
            let status = match locks.get(file_id) {
                None => FileStatus::Available,
                Some(lock) if lock.is_held_by(&cfg.owner_id, &cfg.display_name) => {
                    FileStatus::LockedByYou {
                        locked_at: lock.locked_at.to_rfc3339(),
                        expires_at: lock.expires_at.map(|e| e.to_rfc3339()),
                        lock_type: format!("{:?}", lock.lock_type),
                        expired: lock.is_expired(),
                    }
                }
                Some(lock) if lock.is_expired() => FileStatus::LockedExpired {
                    locked_by: lock.locked_by.clone(),
                    locked_at: lock.locked_at.to_rfc3339(),
                },
                Some(lock) => FileStatus::LockedByOther {
                    locked_by: lock.locked_by.clone(),
                    locked_at: lock.locked_at.to_rfc3339(),
                    expires_at: lock.expires_at.map(|e| e.to_rfc3339()),
                    lock_type: format!("{:?}", lock.lock_type),
                },
            };

            result.push(FileInfo {
                file_id: file_id.clone(),
                name: entry.name.clone(),
                folder: entry.folder.clone(),
                size: entry.size,
                uploaded_by: entry.uploaded_by.clone(),
                uploaded_at: entry.uploaded_at.to_rfc3339(),
                version: entry.version,
                status,
            });
        }

        Ok(result)
    }

    /// A re-upload of content the list already has under the same name: the
    /// blob is checked and written again when it is gone (bucket damage, or
    /// a 1.2.0 save that reverted a check-in), so uploading the file again
    /// repairs it. The entry's checksum covers the plaintext, so a fresh
    /// encryption of the same content is a valid blob for the entry.
    async fn restore_missing_blob(&self, file_id: &str, plaintext: &[u8]) -> Result<()> {
        let key = file_data_key(file_id);
        if !self.s3.object_exists(&key).await? {
            let encrypted = crypto::encrypt_file(plaintext, &self.master_key)?;
            self.s3.put_blob(&key, encrypted).await?;
        }
        Ok(())
    }

    /// Checks shared by single uploads: `Ok(Some(id))` when the same content
    /// already sits under the same name and folder (a resumed upload, which
    /// stays a silent success).
    fn upload_precheck(
        manifest: &Manifest,
        checksum: &str,
        name: &str,
        folder: &str,
    ) -> Result<Option<String>> {
        if let Some((id, e)) = manifest
            .files
            .iter()
            .find(|(_, e)| e.checksum_sha256 == checksum)
        {
            if e.name == name && e.folder == folder {
                return Ok(Some(id.clone()));
            }
            return Err(SyncError::Other(format!(
                "This file is already in the workspace as '{}' in {}. Nothing was added.",
                e.name,
                folder_label(&e.folder)
            )));
        }
        if manifest
            .files
            .values()
            .any(|e| e.name == name && e.folder == folder)
        {
            return Err(SyncError::Other(format!(
                "A file named '{}' already exists in {}. Rename it before uploading.",
                name,
                folder_label(folder)
            )));
        }
        Ok(None)
    }

    /// Upload a new file. The blob is written before the manifest lock is
    /// taken, so a slow upload never blocks teammates.
    pub async fn upload_file(&self, file_path: &Path, folder: Option<&str>) -> Result<String> {
        let file_name = file_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        local::validate_upload_name(&file_name).map_err(SyncError::Other)?;
        let target_folder = folder.unwrap_or("").to_string();
        sanitize_folder_name(&target_folder)?;

        let plaintext = local::read_capped(file_path, MAX_FILE_SIZE)
            .await
            .map_err(|e| {
                if local::is_too_large(&e) {
                    SyncError::Other(too_large_msg())
                } else {
                    SyncError::Io(e)
                }
            })?;
        let checksum = plaintext_sha256(&plaintext);

        let snapshot = self.ensure_manifest_exists().await?;
        if let Some(existing) =
            Self::upload_precheck(&snapshot, &checksum, &file_name, &target_folder)?
        {
            self.restore_missing_blob(&existing, &plaintext).await?;
            return Ok(existing);
        }
        let file_id = unique_file_id_for(&self.master_key, &plaintext, &checksum, &snapshot)?;
        let encrypted = crypto::encrypt_file(&plaintext, &self.master_key)?;
        // Always write: an existing blob at this key may be a leftover whose
        // delete failed, so it cannot be trusted.
        self.s3
            .put_blob(&file_data_key(&file_id), encrypted)
            .await?;

        let entry = FileEntry {
            name: file_name.clone(),
            folder: target_folder.clone(),
            size: plaintext.len() as u64,
            checksum_sha256: checksum.clone(),
            uploaded_by: self.cfg().display_name,
            uploaded_at: Utc::now(),
            version: 1,
        };
        // A blob left behind by a failed commit is removed by GC.
        for _ in 0..2 {
            let committed = self
                .with_manifest_lock(async {
                    let missing = !self.missing_blobs(vec![file_id.clone()]).await.is_empty();
                    if missing || !self.lock_is_fresh() {
                        return Ok(None);
                    }
                    self.commit_locked(|m| {
                        if let Some(existing) =
                            Self::upload_precheck(m, &checksum, &file_name, &target_folder)?
                        {
                            return Ok(Commit::Skip(existing));
                        }
                        if m.files.contains_key(&file_id) {
                            return Err(SyncError::Other(
                                "The file id collided with another entry. Please try again."
                                    .to_string(),
                            ));
                        }
                        m.add_file(file_id.clone(), entry.clone());
                        Ok(Commit::Write(file_id.clone()))
                    })
                    .await
                    .map(Some)
                })
                .await?;
            if let Some(id) = committed {
                return Ok(id);
            }
            // A teammate's delete of the same content removed the blob:
            // write it again, outside the lock, and retry the commit.
            let encrypted = crypto::encrypt_file(&plaintext, &self.master_key)?;
            self.s3
                .put_blob(&file_data_key(&file_id), encrypted)
                .await?;
        }
        Err(SyncError::Other(
            "The upload kept being removed by a teammate's change. Please try again.".to_string(),
        ))
    }

    /// Upload all files in a folder with concurrent S3 uploads and progress
    /// events. Files in subfolders go into the same workspace folder; a name
    /// that occurs twice is reported as skipped.
    pub async fn upload_folder(
        &self,
        folder_path: &Path,
        recursive: bool,
        target_folder: Option<&str>,
        app_handle: Option<&AppHandle>,
    ) -> Result<Vec<String>> {
        let cancelled = self.start_batch();
        let mut file_paths = Vec::new();
        let mut dirs_to_process = vec![folder_path.to_path_buf()];

        while let Some(dir) = dirs_to_process.pop() {
            if cancelled.load(Ordering::Relaxed) {
                return Ok(Vec::new());
            }
            let mut entries = tokio::fs::read_dir(&dir).await?;
            while let Some(entry) = entries.next_entry().await? {
                let path = entry.path();
                let file_type = entry.file_type().await?;
                let name = entry.file_name().to_string_lossy().to_string();
                if file_type.is_file() {
                    if name.starts_with('.') || name == "Thumbs.db" || name == "desktop.ini" {
                        continue;
                    }
                    file_paths.push(path);
                } else if file_type.is_dir() && recursive && !name.starts_with('.') {
                    dirs_to_process.push(path);
                }
            }
        }

        let tf = target_folder.unwrap_or("").to_string();
        self.upload_batch_inner(file_paths, &tf, app_handle, cancelled)
            .await
    }

    /// Upload a list of paths from drag-and-drop, multi-select, or a flash
    /// drive. Each path may be a regular file or a directory (walked
    /// recursively); unreadable paths become `Failed` outcomes.
    pub async fn upload_files_batch(
        &self,
        file_paths: Vec<PathBuf>,
        folder: Option<&str>,
        app_handle: Option<&AppHandle>,
    ) -> Result<Vec<String>> {
        let cancelled = self.start_batch();
        let tf = folder.unwrap_or("").to_string();
        let mut expanded: Vec<PathBuf> = Vec::new();
        for path in file_paths {
            if cancelled.load(Ordering::Relaxed) {
                return Ok(Vec::new());
            }
            match tokio::fs::metadata(&path).await {
                Ok(meta) if meta.is_dir() => {
                    let mut stack = vec![path.clone()];
                    while let Some(dir) = stack.pop() {
                        let mut entries = match tokio::fs::read_dir(&dir).await {
                            Ok(it) => it,
                            Err(_) => continue,
                        };
                        while let Ok(Some(entry)) = entries.next_entry().await {
                            let p = entry.path();
                            let ty = match entry.file_type().await {
                                Ok(t) => t,
                                Err(_) => continue,
                            };
                            let name = entry.file_name().to_string_lossy().to_string();
                            if ty.is_file() {
                                if name.starts_with('.')
                                    || name == "Thumbs.db"
                                    || name == "desktop.ini"
                                {
                                    continue;
                                }
                                expanded.push(p);
                            } else if ty.is_dir() && !name.starts_with('.') {
                                stack.push(p);
                            }
                        }
                    }
                }
                _ => expanded.push(path),
            }
        }
        self.upload_batch_inner(expanded, &tf, app_handle, cancelled)
            .await
    }

    /// Shared implementation for batch uploads — idempotent and resumable.
    ///
    /// 1. Same plaintext + same workspace → same `file_id`, so re-running the
    ///    same flash drive adds nothing.
    /// 2. Blobs are always written (never trusted because they exist) and
    ///    uploaded before the manifest lock is taken.
    /// 3. One manifest commit at the end, re-checked against the fresh
    ///    manifest. "Uploaded" outcomes are emitted only after it succeeds; if
    ///    it fails, every pending file gets a `Failed` outcome.
    /// 4. Blobs that end up unused are left to GC (never deleted here: a
    ///    content-addressed blob can belong to a teammate's entry).
    async fn upload_batch_inner(
        &self,
        file_paths: Vec<PathBuf>,
        target_folder: &str,
        app_handle: Option<&AppHandle>,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Vec<String>> {
        sanitize_folder_name(target_folder)?;
        let manifest_snapshot = self.ensure_manifest_exists().await?;
        // Cancel during "Preparing…" (the walk, the list fetch): nothing
        // has been uploaded yet, so nothing is.
        if cancelled.load(Ordering::Relaxed) {
            return Ok(Vec::new());
        }

        let emit_outcome = |o: &BatchEntryOutcome| {
            if let Some(handle) = app_handle {
                let _ = handle.emit("upload_batch_outcome", o);
            }
        };

        struct ValidatedFile {
            path: PathBuf,
            file_name: String,
        }

        let total = file_paths.len() as u32;
        let mut validated = Vec::new();
        let mut seen_names_in_batch = std::collections::HashSet::new();
        let mut early_outcomes: Vec<BatchEntryOutcome> = Vec::new();

        for path in &file_paths {
            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if let Err(reason) = local::validate_upload_name(&file_name) {
                early_outcomes.push(BatchEntryOutcome::Rejected {
                    name: file_name,
                    reason,
                });
                continue;
            }
            // Two files with one name in the same upload (for example from two
            // subfolders): the first one wins, the second is reported.
            if !seen_names_in_batch.insert(file_name.clone()) {
                early_outcomes.push(BatchEntryOutcome::SkippedNameConflict { name: file_name });
                continue;
            }
            validated.push(ValidatedFile {
                path: path.clone(),
                file_name,
            });
        }

        let early_count = early_outcomes.len() as u32;
        let completed = Arc::new(AtomicU32::new(early_count));
        let failed = Arc::new(AtomicU32::new(0));
        let skipped = Arc::new(AtomicU32::new(early_count));

        for outcome in &early_outcomes {
            emit_outcome(outcome);
        }
        if let Some(handle) = app_handle {
            let _ = handle.emit(
                "upload_progress",
                UploadProgress {
                    completed: early_count,
                    total,
                    current_file: String::new(),
                    skipped: early_count,
                    failed: 0,
                },
            );
        }

        let s3 = &self.s3;
        let master_key = &self.master_key;
        let display_name = self.cfg().display_name;
        let tf = target_folder.to_string();
        let snapshot = &manifest_snapshot;

        type Pending = (String, FileEntry);

        let results: Vec<Option<Pending>> = stream::iter(validated)
            .map(|vf| {
                let completed = Arc::clone(&completed);
                let failed = Arc::clone(&failed);
                let skipped = Arc::clone(&skipped);
                let cancelled = Arc::clone(&cancelled);
                let tf = tf.clone();
                let display_name = display_name.clone();
                async move {
                    if cancelled.load(Ordering::Relaxed) {
                        return None;
                    }
                    let tick = |name: &str| {
                        let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
                        if let Some(handle) = app_handle {
                            let _ = handle.emit(
                                "upload_progress",
                                UploadProgress {
                                    completed: done,
                                    total,
                                    current_file: name.to_string(),
                                    skipped: skipped.load(Ordering::Relaxed),
                                    failed: failed.load(Ordering::Relaxed),
                                },
                            );
                        }
                    };
                    let fail = |outcome: BatchEntryOutcome, name: &str| {
                        failed.fetch_add(1, Ordering::Relaxed);
                        tick(name);
                        emit_outcome(&outcome);
                    };

                    let plaintext = match local::read_capped(&vf.path, MAX_FILE_SIZE).await {
                        Ok(data) => data,
                        Err(e) if local::is_too_large(&e) => {
                            fail(
                                BatchEntryOutcome::Rejected {
                                    name: vf.file_name.clone(),
                                    reason: format!(
                                        "exceeds {} MB size cap",
                                        MAX_FILE_SIZE / (1024 * 1024)
                                    ),
                                },
                                &vf.file_name,
                            );
                            return None;
                        }
                        Err(e) => {
                            fail(
                                BatchEntryOutcome::Failed {
                                    name: vf.file_name.clone(),
                                    reason: format!("could not read source file: {e}"),
                                },
                                &vf.file_name,
                            );
                            return None;
                        }
                    };

                    let checksum = plaintext_sha256(&plaintext);
                    if let Some((existing_id, existing)) = snapshot
                        .files
                        .iter()
                        .find(|(_, e)| e.checksum_sha256 == checksum)
                    {
                        // Y10: the same content is listed; when its blob is
                        // gone, this upload writes it again (a repair).
                        let key = file_data_key(existing_id);
                        let restored = match s3.object_exists(&key).await {
                            Ok(true) => Ok(()),
                            Ok(false) => match crypto::encrypt_file(&plaintext, master_key) {
                                Ok(enc) => s3.put_blob(&key, enc).await.map_err(|e| e.to_string()),
                                Err(e) => Err(e.to_string()),
                            },
                            Err(e) => Err(e.to_string()),
                        };
                        if let Err(reason) = restored {
                            fail(
                                BatchEntryOutcome::Failed {
                                    name: vf.file_name.clone(),
                                    reason: format!(
                                        "the listed copy could not be checked or restored: {reason}"
                                    ),
                                },
                                &vf.file_name,
                            );
                            return None;
                        }
                        skipped.fetch_add(1, Ordering::Relaxed);
                        tick(&vf.file_name);
                        emit_outcome(&BatchEntryOutcome::SkippedDuplicate {
                            file_id: existing_id.clone(),
                            name: vf.file_name,
                            existing_name: existing.name.clone(),
                        });
                        return None;
                    }
                    if snapshot
                        .files
                        .values()
                        .any(|e| e.name == vf.file_name && e.folder == tf)
                    {
                        skipped.fetch_add(1, Ordering::Relaxed);
                        tick(&vf.file_name);
                        emit_outcome(&BatchEntryOutcome::SkippedNameConflict {
                            name: vf.file_name,
                        });
                        return None;
                    }

                    let file_id =
                        match unique_file_id_for(master_key, &plaintext, &checksum, snapshot) {
                            Ok(id) => id,
                            Err(e) => {
                                fail(
                                    BatchEntryOutcome::Failed {
                                        name: vf.file_name.clone(),
                                        reason: e.to_string(),
                                    },
                                    &vf.file_name,
                                );
                                return None;
                            }
                        };
                    let encrypted = match crypto::encrypt_file(&plaintext, master_key) {
                        Ok(enc) => enc,
                        Err(e) => {
                            fail(
                                BatchEntryOutcome::Failed {
                                    name: vf.file_name.clone(),
                                    reason: format!("encryption failed: {e}"),
                                },
                                &vf.file_name,
                            );
                            return None;
                        }
                    };
                    if let Err(e) = s3.put_blob(&file_data_key(&file_id), encrypted).await {
                        fail(
                            BatchEntryOutcome::Failed {
                                name: vf.file_name.clone(),
                                reason: format!("upload failed: {e}"),
                            },
                            &vf.file_name,
                        );
                        return None;
                    }

                    tick(&vf.file_name);
                    Some((
                        file_id,
                        FileEntry {
                            name: vf.file_name,
                            folder: tf,
                            size: plaintext.len() as u64,
                            checksum_sha256: checksum,
                            uploaded_by: display_name,
                            uploaded_at: Utc::now(),
                            version: 1,
                        },
                    ))
                }
            })
            .buffer_unordered(UPLOAD_CONCURRENCY)
            .collect()
            .await;

        let pending: Vec<Pending> = results.into_iter().flatten().collect();
        if pending.is_empty() {
            return Ok(Vec::new());
        }

        // Y2: commit in chunks. The blob check runs under the manifest lock
        // and must end while the lock is fresh (15 s); a chunk is 4 rounds of
        // 32 HEAD requests. Each chunk commits on its own: when one fails,
        // the earlier chunks stay added and every later file is reported.
        const COMMIT_CHUNK: usize = 128;
        let mut added_all = Vec::new();
        let mut chunks = pending.chunks(COMMIT_CHUNK);
        while let Some(chunk) = chunks.next() {
            let committed = self
                .with_manifest_lock(async {
                    let missing = self
                        .missing_blobs(chunk.iter().map(|(id, _)| id.clone()).collect())
                        .await;
                    if !self.lock_is_fresh() {
                        return Err(SyncError::Other(
                            "Checking the uploaded files took too long. Please try again."
                                .to_string(),
                        ));
                    }
                    self.commit_locked(|m| {
                        let mut added = Vec::new();
                        let mut outcomes = Vec::new();
                        let mut by_checksum: std::collections::HashMap<String, (String, String)> =
                            m.files
                                .iter()
                                .map(|(id, e)| {
                                    (e.checksum_sha256.clone(), (id.clone(), e.name.clone()))
                                })
                                .collect();
                        let mut names: std::collections::HashSet<String> = m
                            .files
                            .values()
                            .filter(|e| e.folder == tf)
                            .map(|e| e.name.clone())
                            .collect();
                        for (file_id, entry) in chunk {
                            if missing.contains(file_id) {
                                outcomes.push(BatchEntryOutcome::Failed {
                                    name: entry.name.clone(),
                                    reason:
                                        "a teammate's change removed the upload; upload it again"
                                            .into(),
                                });
                                continue;
                            }
                            if let Some((existing_id, existing_name)) =
                                by_checksum.get(&entry.checksum_sha256)
                            {
                                outcomes.push(BatchEntryOutcome::SkippedDuplicate {
                                    file_id: existing_id.clone(),
                                    name: entry.name.clone(),
                                    existing_name: existing_name.clone(),
                                });
                                continue;
                            }
                            if names.contains(&entry.name) {
                                outcomes.push(BatchEntryOutcome::SkippedNameConflict {
                                    name: entry.name.clone(),
                                });
                                continue;
                            }
                            if m.files.contains_key(file_id) {
                                outcomes.push(BatchEntryOutcome::Failed {
                                    name: entry.name.clone(),
                                    reason:
                                        "file id collided with an unrelated entry; retry the upload"
                                            .into(),
                                });
                                continue;
                            }
                            by_checksum.insert(
                                entry.checksum_sha256.clone(),
                                (file_id.clone(), entry.name.clone()),
                            );
                            names.insert(entry.name.clone());
                            m.add_file(file_id.clone(), entry.clone());
                            added.push(file_id.clone());
                            outcomes.push(BatchEntryOutcome::Uploaded {
                                file_id: file_id.clone(),
                                name: entry.name.clone(),
                                size: entry.size,
                            });
                        }
                        if added.is_empty() {
                            Ok(Commit::Skip((added, outcomes)))
                        } else {
                            Ok(Commit::Write((added, outcomes)))
                        }
                    })
                    .await
                })
                .await;

            match committed {
                Ok((added, outcomes)) => {
                    for outcome in &outcomes {
                        emit_outcome(outcome);
                    }
                    added_all.extend(added);
                }
                Err(e) => {
                    for (_, entry) in chunk.iter().chain(chunks.flatten()) {
                        emit_outcome(&BatchEntryOutcome::Failed {
                            name: entry.name.clone(),
                            reason: format!("not added to the workspace: {e}"),
                        });
                    }
                    return Err(e);
                }
            }
        }
        Ok(added_all)
    }

    /// Checkout: take the lock, then put the current version on this
    /// computer. Never overwrites a local file it did not write:
    /// - this computer's own unchanged copy is refreshed;
    /// - its own edited copy of the current version is kept as is (the user
    ///   continues editing, for example after the lock expired);
    /// - its own edited copy of an older version stays in place and is
    ///   reported in `kept_copy`; the current version goes to a free name.
    pub async fn checkout(
        &self,
        file_id: &str,
        lock_type: Option<LockType>,
    ) -> Result<CheckoutResult> {
        check_id(file_id)?;
        let manifest = self.fetch_manifest().await?;
        let entry = manifest
            .get_file(file_id)
            .ok_or_else(|| SyncError::Other(format!("File not found: {}", file_id)))?
            .clone();

        let lt = lock_type.unwrap_or_else(|| self.cfg().default_lock_type.clone());
        let lock = self.new_lock(file_id, lt);
        let had_lock = self.acquire_file_lock(file_id, &lock).await?;
        self.record_history(file_id, &LockHistoryEntry::locked(&lock))
            .await;

        match self.checkout_local(file_id, &entry).await {
            Ok(result) => Ok(result),
            Err(e) => {
                // Give back a lock this call created; keep one the user held
                // before (it may guard edits on this computer).
                if !had_lock {
                    if let Err(cleanup_err) = self.release_file_lock(file_id).await {
                        eprintln!(
                            "[kerveros] checkout failed and the lock of {} could not be released: {}",
                            file_id, cleanup_err
                        );
                    }
                }
                Err(e)
            }
        }
    }

    async fn checkout_local(&self, file_id: &str, entry: &FileEntry) -> Result<CheckoutResult> {
        let ws = self.cfg().local_cache_dir;
        let store = RecordStore::new(&ws);
        let mut kept_copy = None;

        if let Some(rec) = store.load(file_id, Some(&entry.name), &ws).await {
            if rec.local_path.exists() {
                let local_sum = Self::streaming_sha256(&rec.local_path).await.ok();
                let modified = local_sum.as_deref() != Some(rec.base_checksum.as_str());
                let current = entry
                    .checksum_sha256
                    .eq_ignore_ascii_case(&rec.base_checksum);
                match (modified, current) {
                    // Own copy of the current version, edited or not: keep it.
                    (_, true) => {
                        return Ok(CheckoutResult {
                            path: rec.local_path,
                            kept_copy: None,
                        })
                    }
                    // Own unchanged copy of an older version: refresh it.
                    (false, false) => {
                        let plaintext = self.download_verified(file_id, entry).await?;
                        local::atomic_write(&rec.local_path, &plaintext).await?;
                        store
                            .save(&CheckoutRecord {
                                file_id: file_id.to_string(),
                                local_path: rec.local_path.clone(),
                                base_checksum: entry.checksum_sha256.clone(),
                                base_version: entry.version,
                                legacy: false,
                            })
                            .await?;
                        return Ok(CheckoutResult {
                            path: rec.local_path,
                            kept_copy: None,
                        });
                    }
                    // Own edits of an older version: keep them, report them.
                    (true, false) => kept_copy = Some(rec.local_path.clone()),
                }
            }
        }

        let plaintext = self.download_verified(file_id, entry).await?;
        let dir = if entry.folder.is_empty() {
            ws.clone()
        } else {
            local::folder_dir(&ws, &entry.folder)
        };
        local::create_private_dir(&dir)?;
        let dest = local::pick_free_path(&dir, &local::local_name(&entry.name));
        local::atomic_write(&dest, &plaintext).await?;
        store
            .save(&CheckoutRecord {
                file_id: file_id.to_string(),
                local_path: dest.clone(),
                base_checksum: entry.checksum_sha256.clone(),
                base_version: entry.version,
                legacy: false,
            })
            .await?;
        Ok(CheckoutResult {
            path: dest,
            kept_copy,
        })
    }

    /// Check in: upload the local copy as a new version, then release the
    /// lock. Returns the file's id after the check-in, which changes when the
    /// content changed.
    ///
    /// Safety rules, all checked against the fresh manifest under the
    /// manifest lock:
    /// - The local copy must come from the version that is current now
    ///   (checkout record checksum = manifest checksum). Otherwise a newer
    ///   version would be lost, so the check-in is refused.
    /// - A teammate's live lock refuses the check-in. A missing or expired
    ///   lock is taken again first.
    /// - The new version is written under a new id, and the manifest switches
    ///   to it in one write. An interrupted check-in therefore leaves the old
    ///   version intact and readable. 1.2.0 clients read the new id normally.
    ///
    /// Whatever fails, the local copy is never deleted.
    pub async fn checkin(&self, file_id: &str) -> Result<String> {
        self.checkin_detailed(file_id).await.map(|r| r.file_id)
    }

    /// Check in, and report a local copy kept because it changed during
    /// the upload (Y9).
    pub async fn checkin_detailed(&self, file_id: &str) -> Result<CheckinResult> {
        check_id(file_id)?;
        let cfg = self.cfg();
        let manifest = self.fetch_manifest().await?;
        let entry = manifest.get_file(file_id).cloned();
        let rec = self
            .load_record(file_id, entry.as_ref().map(|e| e.name.as_str()))
            .await
            .ok_or_else(|| {
                SyncError::Other(
                    "This computer has no record of checking out this file, so it cannot tell which \
                     version your copy started from. Choose Edit to check it out again; no local file \
                     is changed."
                        .to_string(),
                )
            })?;
        let kept = format!("Your edits are kept at {}.", rec.local_path.display());
        let with_kept = |e: SyncError| SyncError::Other(format!("{} {}", e, kept));

        let gone = || {
            SyncError::Other(format!(
                "A teammate saved a newer version of this file, or deleted it, after you started \
                 editing. {} Compare your copy with the current version, then check the file out \
                 again to merge your changes.",
                kept
            ))
        };
        let entry = entry.ok_or_else(gone)?;
        if !rec.local_path.exists() {
            return Err(SyncError::Other(format!(
                "File not found at '{}'. Was it moved or deleted? Use 'Discard & Release' to release the lock without saving.",
                rec.local_path.display()
            )));
        }
        let plaintext = local::read_capped(&rec.local_path, MAX_FILE_SIZE)
            .await
            .map_err(|e| {
                if local::is_too_large(&e) {
                    SyncError::Other(format!("{}. {}", too_large_msg(), kept))
                } else {
                    SyncError::Io(e)
                }
            })?;
        let new_checksum = plaintext_sha256(&plaintext);

        let newer = |e: &FileEntry| {
            SyncError::Other(format!(
                "{} checked in a newer version (v{}) after you started editing. {} \
                 Compare the two, then check the file out again to merge your changes.",
                e.uploaded_by, e.version, kept
            ))
        };
        if !entry
            .checksum_sha256
            .eq_ignore_ascii_case(&rec.base_checksum)
        {
            return Err(newer(&entry));
        }

        match self.read_lock(file_id).await.map_err(with_kept)? {
            Some((lock, _)) if !self.holds(&lock) && !lock.is_expired() => {
                return Err(SyncError::Other(format!(
                    "Cannot check in — your lock expired and the file is now being edited by {}. {} \
                     Coordinate with them before retrying.",
                    lock.locked_by, kept
                )));
            }
            // Y11: a live own lock stays. An expired one is renewed (with
            // If-Match) before the upload, so no teammate can take it over
            // while the new version uploads.
            Some((lock, _)) if self.holds(&lock) && !lock.is_expired() => {}
            _ => {
                let lock = self.new_lock(file_id, LockType::Timed);
                self.acquire_file_lock(file_id, &lock)
                    .await
                    .map_err(with_kept)?;
            }
        }

        if new_checksum.eq_ignore_ascii_case(&rec.base_checksum) {
            // Unchanged: release only. A save that lands meanwhile keeps the
            // file and its record, so Edit continues it.
            self.release_file_lock(file_id).await.map_err(with_kept)?;
            self.record_history(
                file_id,
                &LockHistoryEntry::unlocked(file_id, &cfg.display_name),
            )
            .await;
            if self.local_copy_changed(&rec, &new_checksum).await {
                return Ok(CheckinResult {
                    file_id: file_id.to_string(),
                    kept_edits: Some(rec.local_path),
                });
            }
            self.records().remove(file_id).await;
            self.remove_local_copy(&rec).await;
            return Ok(CheckinResult {
                file_id: file_id.to_string(),
                kept_edits: None,
            });
        }

        let encrypted = crypto::encrypt_file(&plaintext, &self.master_key)?;
        let new_id = loop {
            let id = random_file_id();
            if !manifest.files.contains_key(&id) {
                break id;
            }
        };
        self.s3
            .put_blob(&file_data_key(&new_id), encrypted)
            .await
            .map_err(|e| with_kept(e.into()))?;

        let size = plaintext.len() as u64;
        let base = rec.base_checksum.clone();
        let commit = self
            .with_manifest_lock(async {
                // The lock is checked again under the manifest lock: the
                // switch happens only while no teammate holds the file.
                if let Some((lock, _)) = self.read_lock(file_id).await? {
                    if !self.holds(&lock) && !lock.is_expired() {
                        return Err(SyncError::Other(format!(
                            "Cannot check in — {} took over the file during the upload. {}",
                            lock.locked_by, kept
                        )));
                    }
                }
                self.commit_locked(|m| {
                    let current = m.files.get(file_id).cloned().ok_or_else(gone)?;
                    if !current.checksum_sha256.eq_ignore_ascii_case(&base) {
                        return Err(newer(&current));
                    }
                    if m.files.contains_key(&new_id) {
                        return Err(SyncError::Other(
                            "The new version's id collided with another entry. Please try again."
                                .to_string(),
                        ));
                    }
                    let mut next = current;
                    next.version += 1;
                    next.size = size;
                    next.checksum_sha256 = new_checksum.clone();
                    next.uploaded_by = cfg.display_name.clone();
                    next.uploaded_at = Utc::now();
                    m.remove_file(file_id);
                    m.add_file(new_id.clone(), next);
                    Ok(Commit::Write(()))
                })
                .await?;
                // No entry points at the old blob now. Delete it while the
                // lock is held, so an upload of the same content that needs it
                // sees the delete and writes the blob again.
                if self.blob_deletes_allowed().await {
                    let _ = self.s3.delete_object(&file_data_key(file_id)).await;
                }
                Ok(())
            })
            .await;
        if let Err(e) = commit {
            // The new blob stays unreferenced; GC removes it later.
            return Err(match e {
                SyncError::Other(msg) if msg.contains(&kept) => SyncError::Other(msg),
                other => with_kept(other),
            });
        }

        // The switch is done. The rest is cleanup and never fails the call.
        self.move_history(file_id, &new_id).await;
        self.record_history(
            &new_id,
            &LockHistoryEntry::unlocked(&new_id, &cfg.display_name),
        )
        .await;
        if let Err(e) = self.release_file_lock(file_id).await {
            eprintln!(
                "[kerveros] could not release the old lock of {}: {}",
                file_id, e
            );
        }
        self.records().remove(file_id).await;
        // Y9: the editor may have saved again during the upload. Delete the
        // local copy only when it still holds what was checked in; else keep
        // it as a checkout record of the new version, so Edit continues it.
        if !self.local_copy_changed(&rec, &new_checksum).await {
            self.remove_local_copy(&rec).await;
            return Ok(CheckinResult {
                file_id: new_id,
                kept_edits: None,
            });
        }
        let saved = self
            .records()
            .save(&CheckoutRecord {
                file_id: new_id.clone(),
                local_path: rec.local_path.clone(),
                base_checksum: new_checksum.clone(),
                base_version: entry.version + 1,
                legacy: false,
            })
            .await;
        if let Err(e) = saved {
            eprintln!("[kerveros] could not keep the record of newer edits: {}", e);
        }
        Ok(CheckinResult {
            file_id: new_id,
            kept_edits: Some(rec.local_path),
        })
    }

    /// Check if a locally checked-out file has been modified.
    pub async fn is_locally_modified(&self, file_id: &str) -> Result<bool> {
        let manifest = self.fetch_manifest().await?;
        let name = manifest.get_file(file_id).map(|e| e.name.clone());
        Ok(self.record_modified(file_id, name.as_deref()).await)
    }

    async fn record_modified(&self, file_id: &str, name: Option<&str>) -> bool {
        let Some(rec) = self.load_record(file_id, name).await else {
            return false;
        };
        if !rec.local_path.exists() {
            return false;
        }
        match Self::streaming_sha256(&rec.local_path).await {
            Ok(current) => !current.eq_ignore_ascii_case(&rec.base_checksum),
            // Unreadable or over the size cap: treat as modified so the UI
            // never hides edits.
            Err(_) => true,
        }
    }

    /// Batch check which files have been locally modified.
    pub async fn check_modified_files(&self, file_ids: &[String]) -> Result<Vec<String>> {
        if file_ids.is_empty() {
            return Ok(Vec::new());
        }
        let manifest = self.fetch_manifest().await?;
        let mut modified = Vec::new();
        for file_id in file_ids {
            let Some(entry) = manifest.get_file(file_id) else {
                continue;
            };
            if self.record_modified(file_id, Some(&entry.name)).await {
                modified.push(file_id.clone());
            }
        }
        Ok(modified)
    }

    /// Streaming SHA-256 of a local file, with hard size cap.
    async fn streaming_sha256(path: &Path) -> Result<String> {
        use tokio::io::AsyncReadExt;
        let mut file = tokio::fs::File::open(path).await?;
        let meta = file.metadata().await?;
        if meta.len() > MAX_FILE_SIZE {
            return Err(SyncError::Other(too_large_msg()));
        }
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut total: u64 = 0;
        loop {
            let n = file.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > MAX_FILE_SIZE {
                return Err(SyncError::Other(too_large_msg()));
            }
            hasher.update(&buf[..n]);
        }
        Ok(hex::encode(hasher.finalize()))
    }

    /// Sweep stale locks. Releases indefinite locks older than
    /// `max_indefinite_age_days` and timed locks more than
    /// `max_expired_grace_hours` past their expiry. Each delete uses the ETag
    /// that was read, so a lock someone just took again is left alone. Each
    /// release is recorded in the file's history.
    pub async fn cleanup_stale_locks(
        &self,
        max_indefinite_age_days: i64,
        max_expired_grace_hours: i64,
    ) -> Result<u32> {
        let lock_keys = self.s3.list_objects(LOCKS_PREFIX).await?;
        let now = Utc::now();
        let by = self.cfg().display_name;
        let mut released: u32 = 0;

        for key in lock_keys {
            let Some(file_id) = key
                .strip_prefix(LOCKS_PREFIX)
                .and_then(|k| k.strip_suffix(".lock"))
                .map(str::to_string)
            else {
                continue;
            };
            let Ok((data, etag)) = self.s3.get_lock_tagged(&key).await else {
                continue;
            };
            let Some(lock) = parse_lock(&data) else {
                continue;
            };

            let stale = match lock.lock_type {
                LockType::Indefinite => (now - lock.locked_at).num_days() > max_indefinite_age_days,
                LockType::Timed => lock
                    .expires_at
                    .map(|exp| (now - exp).num_hours() > max_expired_grace_hours)
                    .unwrap_or(false),
            };
            if !stale {
                continue;
            }
            let deleted = match etag {
                Some(tag) => self.s3.delete_object_if_match(&key, &tag).await,
                None => self.s3.delete_object(&key).await,
            };
            if deleted.is_err() {
                continue;
            }
            self.record_history(
                &file_id,
                &LockHistoryEntry::force_unlocked(&file_id, &by, "auto-cleanup: stale lock"),
            )
            .await;
            released += 1;
        }

        Ok(released)
    }

    /// Force unlock: delete lock, record force_unlock history.
    pub async fn force_unlock(&self, file_id: &str, reason: &str) -> Result<()> {
        check_id(file_id)?;
        self.s3.delete_object(&lock_key(file_id)).await?;
        let by = self.cfg().display_name;
        self.record_history(
            file_id,
            &LockHistoryEntry::force_unlocked(file_id, &by, reason),
        )
        .await;
        Ok(())
    }

    /// Delete a file: the manifest entry goes first, so a failure leaves the
    /// file complete and listed. The blob, lock and history follow.
    pub async fn delete_file(&self, file_id: &str) -> Result<()> {
        check_id(file_id)?;
        // Y12: hold the file lock for the delete. A teammate's live lock
        // refuses the delete, and a checkout that starts meanwhile is
        // refused by ours.
        // A live lock of our own stays as it is (an Indefinite lock must not
        // turn Timed when the delete fails).
        let own_live = matches!(
            self.read_lock(file_id).await?,
            Some((lock, _)) if self.holds(&lock) && !lock.is_expired()
        );
        let had_own_lock = own_live
            || match self
                .acquire_file_lock(file_id, &self.new_lock(file_id, LockType::Timed))
                .await
            {
                Ok(had) => had,
                Err(SyncError::Other(msg)) if msg.starts_with("File is locked by ") => {
                    return Err(SyncError::Other(format!(
                        "Cannot delete — file is being edited by {}",
                        &msg["File is locked by ".len()..]
                    )));
                }
                Err(e) => return Err(e),
            };

        let removed = self
            .with_manifest_lock(async {
                // Checked again here: an own lock can expire during the wait
                // for the manifest lock, and a teammate can take it over.
                if let Some((lock, _)) = self.read_lock(file_id).await? {
                    if !self.holds(&lock) && !lock.is_expired() {
                        return Err(SyncError::Other(format!(
                            "Cannot delete — file is being edited by {}",
                            lock.locked_by
                        )));
                    }
                }
                let name = self
                    .commit_locked(|m| match m.remove_file(file_id) {
                        Some(e) => Ok(Commit::Write(Some(e.name))),
                        None => Ok(Commit::Skip(None)),
                    })
                    .await?;
                // Under the lock, after the entry is gone (see
                // `with_manifest_lock`).
                if name.is_some() && self.blob_deletes_allowed().await {
                    let _ = self.s3.delete_object(&file_data_key(file_id)).await;
                }
                Ok(name)
            })
            .await;
        let name = match removed {
            Ok(name) => name,
            Err(e) => {
                // Nothing was deleted: give back a lock taken only for this.
                if !had_own_lock {
                    let _ = self.release_file_lock(file_id).await;
                }
                return Err(e);
            }
        };

        // Only our own lock goes (If-Match), never one a teammate holds.
        let _ = self.release_file_lock(file_id).await;
        let _ = self.s3.delete_object(&history_key(file_id)).await;
        if let Some(rec) = self.load_record(file_id, name.as_deref()).await {
            // Unsaved edits on this computer stay; only an unchanged copy goes.
            if !self.record_modified(file_id, name.as_deref()).await {
                self.remove_local_copy(&rec).await;
            }
            self.records().remove(file_id).await;
        }
        Ok(())
    }

    /// Discard & Release: delete this computer's copy (only the file the
    /// checkout wrote) and release the lock if it is ours.
    /// 1.2.0 kept only a checksum per checkout (`.checksums/<id>.sha256`):
    /// the local path came from the manifest name at each use. Bind each such
    /// record to the name it has now, once, so a teammate's later rename
    /// cannot point a check-in or Discard at another local file. Runs on
    /// connect (`RecordStore::load` also pins a record on first use); returns
    /// how many records it pinned.
    pub async fn pin_legacy_records(&self) -> usize {
        let ws = self.cfg().local_cache_dir.clone();
        let Ok(mut dir) = tokio::fs::read_dir(ws.join(".checksums")).await else {
            return 0;
        };
        let Ok(manifest) = self.fetch_manifest().await else {
            return 0;
        };
        let store = self.records();
        let mut pinned = 0;
        while let Ok(Some(entry)) = dir.next_entry().await {
            let file_name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = file_name.strip_suffix(".sha256") else {
                continue;
            };
            let Some(name) = manifest.get_file(id).map(|e| e.name.clone()) else {
                continue;
            };
            if let Some(rec) = store.load(id, Some(&name), &ws).await {
                if rec.legacy && store.save(&rec).await.is_ok() {
                    pinned += 1;
                }
            }
        }
        pinned
    }

    /// Discard: release the lock and delete the local copy. Returns the path
    /// of a local file that was kept instead (see the 1.x record note).
    pub async fn cancel_checkout(&self, file_id: &str) -> Result<Option<PathBuf>> {
        check_id(file_id)?;
        let name = self
            .fetch_manifest()
            .await
            .ok()
            .and_then(|m| m.get_file(file_id).map(|e| e.name.clone()));
        let mut kept = None;
        if let Some(rec) = self.load_record(file_id, name.as_deref()).await {
            // A 1.x record's path comes from a name a teammate can change:
            // a changed file there may be another file's edits, so it stays.
            let keep = rec.legacy && self.record_modified(file_id, name.as_deref()).await;
            if keep {
                kept = Some(rec.local_path.clone());
            } else {
                self.remove_local_copy(&rec).await;
            }
            self.records().remove(file_id).await;
        }

        if self.release_file_lock(file_id).await? {
            let by = self.cfg().display_name;
            self.record_history(file_id, &LockHistoryEntry::unlocked(file_id, &by))
                .await;
        }
        Ok(kept)
    }

    /// Download a read-only copy without locking. Each file gets its own
    /// folder under `.readonly/`, and the copy is made read-only.
    pub async fn download_copy(&self, file_id: &str) -> Result<PathBuf> {
        check_id(file_id)?;
        let manifest = self.fetch_manifest().await?;
        let entry = manifest
            .get_file(file_id)
            .ok_or_else(|| SyncError::Other(format!("File not found: {}", file_id)))?
            .clone();
        let plaintext = self.download_verified(file_id, &entry).await?;

        let dir = self.cfg().local_cache_dir.join(".readonly").join(file_id);
        local::create_private_dir(&dir)?;
        let dest = dir.join(local::local_name(&entry.name));
        if dest.exists() {
            if let Ok(meta) = std::fs::metadata(&dest) {
                let mut perms = meta.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                let _ = std::fs::set_permissions(&dest, perms);
            }
            let _ = tokio::fs::remove_file(&dest).await;
        }
        local::atomic_write(&dest, &plaintext).await?;
        if let Ok(meta) = std::fs::metadata(&dest) {
            let mut perms = meta.permissions();
            perms.set_readonly(true);
            let _ = std::fs::set_permissions(&dest, perms);
        }
        Ok(dest)
    }

    /// Remove all read-only view copies (on disconnect).
    pub async fn remove_view_copies(&self) {
        let dir = self.cfg().local_cache_dir.join(".readonly");
        if dir.is_dir() {
            make_tree_writable(&dir);
            let _ = tokio::fs::remove_dir_all(&dir).await;
        }
    }

    /// Download and parse the JSONL lock history for a file.
    pub async fn get_lock_history(&self, file_id: &str) -> Result<Vec<LockHistoryEntry>> {
        check_id(file_id)?;
        let data = match self.s3.get_object(&history_key(file_id)).await {
            Ok(d) => d,
            Err(S3Error::NotFound(_)) => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };

        let text = String::from_utf8(data).map_err(|e| SyncError::Other(e.to_string()))?;
        Ok(text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .filter_map(|l| serde_json::from_str::<LockHistoryEntry>(l).ok())
            .collect())
    }

    /// Backup: every file decrypted into `backup_dir/<folder>/<name>`, plus
    /// the readable manifest and each file's history in `backup_dir/_kerveros/`.
    /// Never overwrites a file: a name that is taken gets " (2)" and so on.
    /// A file that fails is reported in `skipped` and the backup continues.
    pub async fn backup_all(&self, backup_dir: &Path) -> Result<BackupReport> {
        // Folders hold decrypted names: private to the user, like every
        // folder the app creates. A folder that exists keeps its mode.
        local::create_private_dir(backup_dir)?;
        let manifest = self.fetch_manifest().await?;
        let mut report = BackupReport::default();

        // A new metadata folder for each backup: an earlier backup in the same
        // place keeps its manifest and history, which verify its files.
        let meta_dir = local::pick_free_path(backup_dir, "_kerveros");
        local::create_private_dir(&meta_dir.join("history"))?;
        let manifest_json =
            serde_json::to_string_pretty(&manifest).map_err(|e| SyncError::Other(e.to_string()))?;
        local::atomic_write(&meta_dir.join("manifest.json"), manifest_json.as_bytes()).await?;

        let mut entries: Vec<(&String, &FileEntry)> = manifest.files.iter().collect();
        entries.sort_by(|a, b| (&a.1.folder, &a.1.name).cmp(&(&b.1.folder, &b.1.name)));
        let mut folder_dirs: std::collections::HashMap<String, PathBuf> =
            std::collections::HashMap::new();

        for (file_id, entry) in entries {
            let skip = |report: &mut BackupReport, reason: String| {
                report.skipped.push(SkippedFile {
                    name: entry.name.clone(),
                    reason,
                })
            };
            if local::check_file_id(file_id).is_err() {
                skip(&mut report, "the entry has an invalid id".to_string());
                continue;
            }
            let dir = if entry.folder.is_empty() {
                backup_dir.to_path_buf()
            } else if let Some(d) = folder_dirs.get(&entry.folder) {
                d.clone()
            } else {
                let name = local::local_name(&entry.folder);
                let wanted = backup_dir.join(&name);
                let d = if wanted.exists() && !wanted.is_dir() {
                    local::pick_free_path(backup_dir, &format!("{} (folder)", name))
                } else {
                    wanted
                };
                folder_dirs.insert(entry.folder.clone(), d.clone());
                d
            };
            if let Err(e) = local::create_private_dir(&dir) {
                skip(&mut report, format!("could not create the folder: {e}"));
                continue;
            }
            let plaintext = match self.download_verified(file_id, entry).await {
                Ok(p) => p,
                Err(e) => {
                    skip(&mut report, e.to_string());
                    continue;
                }
            };
            let dest = local::pick_free_path(&dir, &local::local_name(&entry.name));
            if let Err(e) = local::atomic_write(&dest, &plaintext).await {
                skip(&mut report, format!("could not write the file: {e}"));
                continue;
            }
            report.saved.push(entry.name.clone());

            if let Ok(data) = self.s3.get_object(&history_key(file_id)).await {
                let _ = local::atomic_write(
                    &meta_dir.join("history").join(format!("{}.jsonl", file_id)),
                    &data,
                )
                .await;
            }
        }

        if !report.skipped.is_empty() {
            eprintln!(
                "[kerveros] Backup completed with {} files skipped",
                report.skipped.len()
            );
        }
        Ok(report)
    }

    /// List all unique folder names from the manifest.
    pub async fn list_folders(&self) -> Result<Vec<String>> {
        let manifest = self.fetch_manifest().await?;
        let mut folders: Vec<String> = manifest
            .files
            .values()
            .map(|e| e.folder.clone())
            .filter(|f| !f.is_empty())
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        folders.sort();
        Ok(folders)
    }

    /// Move a file to a different folder. Checks for duplicate names in the
    /// target folder.
    pub async fn move_file(&self, file_id: &str, new_folder: &str) -> Result<()> {
        check_id(file_id)?;
        sanitize_folder_name(new_folder)?;
        let target = new_folder.to_string();
        self.commit_manifest(|m| {
            let name = m
                .files
                .get(file_id)
                .ok_or_else(|| SyncError::Other(format!("File not found: {}", file_id)))?
                .name
                .clone();
            if m.files
                .iter()
                .any(|(id, e)| id != file_id && e.name == name && e.folder == target)
            {
                return Err(SyncError::Other(format!(
                    "A file named '{}' already exists in {}",
                    name,
                    folder_label(&target)
                )));
            }
            if let Some(e) = m.files.get_mut(file_id) {
                e.folder = target.clone();
            }
            Ok(Commit::Write(()))
        })
        .await
    }

    /// Update the engine's config fields at runtime. Needs only shared
    /// access, so it never waits for a running batch.
    pub fn update_config(
        &self,
        display_name: Option<String>,
        default_lock_type: Option<LockType>,
        default_ttl_hours: Option<i64>,
        local_cache_dir: Option<PathBuf>,
    ) {
        let mut c = self.config.write().unwrap_or_else(|e| e.into_inner());
        if let Some(name) = display_name {
            c.display_name = name;
        }
        if let Some(lt) = default_lock_type {
            c.default_lock_type = lt;
        }
        if let Some(ttl) = default_ttl_hours {
            c.default_ttl_hours = ttl;
        }
        if let Some(dir) = local_cache_dir {
            c.local_cache_dir = dir;
        }
    }

    /// Securely wipe the master key from memory and clear the manifest cache.
    pub async fn wipe(&mut self) {
        self.master_key.zeroize();
        let mut cache = self.manifest_cache.lock().await;
        *cache = None;
    }

    /// Create a folder. Since folders are implicit, this is a no-op validation
    /// that returns Ok if the name is valid.
    pub async fn create_folder(&self, name: &str) -> Result<()> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(SyncError::Other("Folder name cannot be empty".to_string()));
        }
        sanitize_folder_name(trimmed)?;
        Ok(())
    }

    /// Garbage-collect blobs that no manifest entry references. Safety:
    /// - runs under the manifest lock;
    /// - refuses when the manifest is missing over existing blobs
    ///   (`fetch_manifest_tagged` errors);
    /// - deletes only blobs older than 24 hours by the provider's own clock,
    ///   so blobs of uploads and check-ins that are still running are safe
    ///   even when this computer's clock is wrong.
    pub async fn garbage_collect(&self) -> Result<u32> {
        // Hold the manifest lock, as 1.2.0 clients do for their commits, so a
        // commit cannot add a reference between the read and the deletes.
        self.with_manifest_lock(self.garbage_collect_locked()).await
    }

    async fn garbage_collect_locked(&self) -> Result<u32> {
        let (manifest, _etag, exists) = self.fetch_manifest_tagged(true).await?;
        if !exists {
            return Ok(0);
        }
        let valid_keys: std::collections::HashSet<String> = manifest
            .files
            .keys()
            .map(|fid| file_data_key(fid))
            .collect();

        const GC_GRACE_SECS: i64 = 24 * 60 * 60;
        let server_now = self.s3.server_now().await?;
        let orphans: Vec<String> = self
            .s3
            .list_objects_with_last_modified(".kerveros/files/")
            .await?
            .into_iter()
            .filter(|(key, last_modified)| {
                !valid_keys.contains(key)
                    && last_modified
                        .map(|lm| (server_now - lm).num_seconds() > GC_GRACE_SECS)
                        .unwrap_or(false)
            })
            .map(|(k, _)| k)
            .collect();

        let mut deleted = 0u32;
        if !orphans.is_empty() && !self.blob_deletes_allowed().await {
            return Ok(0); // a 1.2.0 save may still need them (Y7)
        }
        for key in &orphans {
            if !self.may_delete_blobs() {
                break; // the rest waits for the next GC
            }
            match self.s3.delete_object(key).await {
                Ok(()) => deleted += 1,
                Err(e) => eprintln!("[kerveros] GC: failed to delete an orphan blob: {}", e),
            }
        }
        if deleted > 0 {
            eprintln!("[kerveros] GC: deleted {} orphaned blobs", deleted);
        }
        Ok(deleted)
    }
}

fn make_tree_writable(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                make_tree_writable(&p);
            } else if let Ok(meta) = std::fs::metadata(&p) {
                let mut perms = meta.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                let _ = std::fs::set_permissions(&p, perms);
            }
        }
    }
}

impl Drop for SyncEngine {
    /// Defense-in-depth: wipe the master key when the engine is dropped for
    /// any reason (disconnect already calls `wipe()`, but reconnect paths
    /// replace the engine wholesale and would otherwise leave the old key
    /// bytes in freed memory).
    fn drop(&mut self) {
        self.master_key.zeroize();
    }
}

#[cfg(test)]
mod content_id_tests {
    use super::*;

    #[test]
    fn content_id_is_deterministic_for_same_inputs() {
        let key = [42u8; 32];
        let plaintext = b"hello world";
        let a = content_addressed_id(&key, plaintext, 0);
        let b = content_addressed_id(&key, plaintext, 0);
        assert_eq!(a, b);
        assert_eq!(a.len(), 12, "id should be 12 hex chars wide");
    }

    #[test]
    fn content_id_changes_with_master_key() {
        let plaintext = b"shared content";
        let a = content_addressed_id(&[1u8; 32], plaintext, 0);
        let b = content_addressed_id(&[2u8; 32], plaintext, 0);
        assert_ne!(
            a, b,
            "different workspaces must not collide on same content"
        );
    }

    #[test]
    fn content_id_changes_with_plaintext() {
        let key = [42u8; 32];
        let a = content_addressed_id(&key, b"alpha", 0);
        let b = content_addressed_id(&key, b"beta", 0);
        assert_ne!(a, b);
    }

    #[test]
    fn collision_salt_changes_id() {
        let key = [42u8; 32];
        let plaintext = b"hello";
        let a = content_addressed_id(&key, plaintext, 0);
        let b = content_addressed_id(&key, plaintext, 1);
        let c = content_addressed_id(&key, plaintext, 2);
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_ne!(b, c);
    }

    #[test]
    fn empty_plaintext_is_handled() {
        let id = content_addressed_id(&[7u8; 32], b"", 0);
        assert_eq!(id.len(), 12);
    }

    #[test]
    fn checksum_changes_with_content() {
        assert_ne!(plaintext_sha256(b"a"), plaintext_sha256(b"b"));
    }

    #[test]
    fn checksum_is_deterministic() {
        assert_eq!(
            plaintext_sha256(b"the quick brown fox"),
            plaintext_sha256(b"the quick brown fox"),
        );
    }

    #[test]
    fn checksum_is_64_hex_chars() {
        let h = plaintext_sha256(b"x");
        assert_eq!(h.len(), 64);
        assert!(h.chars().all(|c| c.is_ascii_hexdigit()));
    }

    fn entry(checksum: &str, name: &str) -> FileEntry {
        FileEntry {
            name: name.into(),
            folder: "".into(),
            size: 0,
            checksum_sha256: checksum.into(),
            uploaded_by: "".into(),
            uploaded_at: chrono::Utc::now(),
            version: 1,
        }
    }

    #[test]
    fn unique_id_returns_salt_zero_when_manifest_is_empty() {
        let key = [3u8; 32];
        let plaintext = b"hello";
        let checksum = plaintext_sha256(plaintext);
        let manifest = Manifest::new([0u8; 16]);
        let id = unique_file_id_for(&key, plaintext, &checksum, &manifest).unwrap();
        assert_eq!(id, content_addressed_id(&key, plaintext, 0));
    }

    #[test]
    fn unique_id_returns_existing_id_on_idempotent_re_upload() {
        // Same plaintext + same checksum already in manifest → reuse the id.
        let key = [3u8; 32];
        let plaintext = b"hello again";
        let checksum = plaintext_sha256(plaintext);
        let id_zero = content_addressed_id(&key, plaintext, 0);
        let mut manifest = Manifest::new([0u8; 16]);
        manifest.add_file(id_zero.clone(), entry(&checksum, "foo.txt"));
        let id = unique_file_id_for(&key, plaintext, &checksum, &manifest).unwrap();
        assert_eq!(id, id_zero, "must reuse the existing id for idempotency");
    }

    #[test]
    fn unique_id_walks_to_next_salt_on_collision() {
        // Synthesize a collision by populating the manifest with an entry at
        // the salt-0 key but a different checksum. The resolver must skip to
        // salt 1.
        let key = [3u8; 32];
        let plaintext = b"colliding plaintext";
        let our_checksum = plaintext_sha256(plaintext);
        let id_zero = content_addressed_id(&key, plaintext, 0);
        let id_one = content_addressed_id(&key, plaintext, 1);

        let mut manifest = Manifest::new([0u8; 16]);
        manifest.add_file(id_zero.clone(), entry("not_our_checksum", "imposter.bin"));
        let id = unique_file_id_for(&key, plaintext, &our_checksum, &manifest).unwrap();
        assert_ne!(
            id, id_zero,
            "must NOT reuse id whose entry has different checksum"
        );
        assert_eq!(id, id_one, "must walk to salt 1");
    }

    #[test]
    fn folder_names_reject_traversal_and_separators() {
        assert!(sanitize_folder_name("").is_ok(), "root folder is allowed");
        assert!(sanitize_folder_name("Contracts 2026").is_ok());
        assert!(sanitize_folder_name("Συμβόλαια").is_ok());
        assert!(sanitize_folder_name("..").is_err());
        assert!(sanitize_folder_name(".").is_err());
        assert!(sanitize_folder_name("../../etc").is_err());
        assert!(sanitize_folder_name("a/b").is_err());
        assert!(sanitize_folder_name("a\\b").is_err());
        assert!(sanitize_folder_name("a\0b").is_err());
        assert!(sanitize_folder_name("a\nb").is_err());
        assert!(sanitize_folder_name("   ").is_err());
        assert!(sanitize_folder_name(&"x".repeat(101)).is_err());
        assert!(sanitize_folder_name(&"x".repeat(100)).is_ok());
    }

    #[test]
    fn plaintext_checksum_verification_detects_substitution() {
        let data = b"the real document";
        let expected = plaintext_sha256(data);
        assert!(verify_plaintext_checksum(data, &expected, "doc.pdf").is_ok());
        // Case-insensitive hex comparison must still pass.
        assert!(verify_plaintext_checksum(data, &expected.to_uppercase(), "doc.pdf").is_ok());
        // A swapped-in blob (valid ciphertext of DIFFERENT content) must fail.
        assert!(verify_plaintext_checksum(b"substituted content", &expected, "doc.pdf").is_err());
    }

    use crate::local::atomic_write;

    #[tokio::test]
    async fn atomic_write_replaces_existing_and_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.bin");
        atomic_write(&dest, b"first").await.unwrap();
        atomic_write(&dest, b"second").await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"second");
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "no temp files may remain");
    }

    #[test]
    fn unique_id_returns_idempotent_at_higher_salt() {
        // salt-0 collides with imposter; salt-1 already holds OUR checksum →
        // return that one (idempotent recovery from a prior collision-bump).
        let key = [3u8; 32];
        let plaintext = b"sequel";
        let our_checksum = plaintext_sha256(plaintext);
        let id_zero = content_addressed_id(&key, plaintext, 0);
        let id_one = content_addressed_id(&key, plaintext, 1);

        let mut manifest = Manifest::new([0u8; 16]);
        manifest.add_file(id_zero, entry("imposter_checksum", "imposter.bin"));
        manifest.add_file(id_one.clone(), entry(&our_checksum, "ours.bin"));
        let id = unique_file_id_for(&key, plaintext, &our_checksum, &manifest).unwrap();
        assert_eq!(id, id_one);
    }
}
