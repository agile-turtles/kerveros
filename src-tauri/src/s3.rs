// SPDX-License-Identifier: GPL-3.0-or-later
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aws_credential_types::Credentials;
use aws_sdk_s3::{
    config::{BehaviorVersion, Region, StalledStreamProtectionConfig},
    error::SdkError,
    Client,
};
use aws_smithy_types::timeout::TimeoutConfig;
use chrono::{DateTime, Utc};
use thiserror::Error;

#[derive(Error, Debug)]
pub enum S3Error {
    #[error("S3 operation failed: {0}")]
    Operation(String),
    #[error("Object not found: {0}")]
    NotFound(String),
    #[error("Conflict: object already exists or changed")]
    Conflict,
    #[error("Object {0} is larger than the {1}-byte limit")]
    TooLarge(String, u64),
}

pub type Result<T> = std::result::Result<T, S3Error>;

#[derive(Clone)]
pub struct BucketConfig {
    pub endpoint: String,
    pub bucket: String,
    pub access_key: String,
    pub secret_key: String,
    pub region: String,
}

/// Which conditional writes the provider enforces. Found by the probe in
/// `test_connection`; until then both are assumed. When a provider ignores a
/// header, `put_object_cond` emulates it with a HEAD first. That is racy, but
/// it is the best the provider allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Capabilities {
    pub if_none_match: bool,
    pub if_match: bool,
}

/// Write precondition for `put_object_cond`.
#[derive(Debug, Clone, Copy)]
pub enum PutCond<'a> {
    None,
    /// Create only: `If-None-Match: *`.
    IfNoneMatch,
    /// Replace only this version: `If-Match: <etag>`.
    IfMatch(&'a str),
}

/// Small objects (manifest, locks, history) are capped so a hostile or broken
/// bucket cannot make the app allocate without limit.
pub const MAX_SMALL_OBJECT: u64 = 64 * 1024 * 1024;

/// A lock record is about 250 bytes. Anyone with write access can put
/// objects under `locks/` (locks are plain JSON), and a refresh reads every
/// lock, so lock reads get a much smaller cap.
pub const MAX_LOCK_OBJECT: u64 = 64 * 1024;

/// Retry a fallible async operation up to `max_attempts` times with exponential
/// backoff. Only retries on `S3Error::Operation` (transient errors), not on
/// `NotFound`, `Conflict` or `TooLarge`, which are deterministic.
async fn with_retry<F, Fut, T>(max_attempts: u32, mut f: F) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let mut attempt = 0;
    loop {
        attempt += 1;
        match f().await {
            Ok(val) => return Ok(val),
            Err(S3Error::Operation(msg)) if attempt < max_attempts => {
                let delay = Duration::from_millis(100 * 2u64.pow(attempt - 1));
                tokio::time::sleep(delay).await;
                if attempt == max_attempts - 1 {
                    eprintln!("[kerveros] S3 retry {}/{}: {}", attempt, max_attempts, msg);
                }
            }
            Err(e) => return Err(e),
        }
    }
}

pub struct S3Client {
    /// Small requests: whole-operation timeouts, because a hung lock or
    /// manifest call must fail fast.
    client: Client,
    /// File blob uploads: no operation timeout, because a large file on a
    /// slow uplink takes minutes. Stalled-stream protection ends a body that
    /// stops moving; `put_blob` bounds the wait for the response.
    blob_client: Client,
    /// File blob downloads: a 60 s limit to the response head only; the body
    /// may take as long as it keeps moving.
    blob_get_client: Client,
    bucket: String,
    if_none_match: AtomicBool,
    if_match: AtomicBool,
}

fn build_client(config: &BucketConfig, timeouts: TimeoutConfig) -> Client {
    let credentials = Credentials::new(
        &config.access_key,
        &config.secret_key,
        None,
        None,
        "kerveros",
    );
    let s3_config = aws_sdk_s3::Config::builder()
        .behavior_version(BehaviorVersion::latest())
        .endpoint_url(&config.endpoint)
        .region(Region::new(config.region.clone()))
        .credentials_provider(credentials)
        .force_path_style(true)
        .timeout_config(timeouts)
        .stalled_stream_protection(
            StalledStreamProtectionConfig::enabled()
                .grace_period(Duration::from_secs(30))
                .build(),
        )
        .build();
    Client::from_conf(s3_config)
}

fn map_put_err<E: std::fmt::Debug>(err: SdkError<E>) -> S3Error {
    if is_precondition_failed(&err) {
        S3Error::Conflict
    } else {
        S3Error::Operation(detailed_error(&err))
    }
}

impl S3Client {
    pub fn new(config: BucketConfig) -> Result<Self> {
        let small = TimeoutConfig::builder()
            .connect_timeout(Duration::from_secs(10))
            .operation_timeout(Duration::from_secs(30))
            .operation_attempt_timeout(Duration::from_secs(15))
            .build();
        let blob = TimeoutConfig::builder()
            .connect_timeout(Duration::from_secs(10))
            .build();
        let blob_get = TimeoutConfig::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .build();
        Ok(Self {
            client: build_client(&config, small),
            blob_client: build_client(&config, blob),
            blob_get_client: build_client(&config, blob_get),
            bucket: config.bucket,
            if_none_match: AtomicBool::new(true),
            if_match: AtomicBool::new(true),
        })
    }

    pub fn capabilities(&self) -> Capabilities {
        Capabilities {
            if_none_match: self.if_none_match.load(Ordering::Relaxed),
            if_match: self.if_match.load(Ordering::Relaxed),
        }
    }

    /// Upload data to a key. When `if_none_match` is true the write only
    /// succeeds if the key does not exist yet (412 → `S3Error::Conflict`).
    pub async fn put_object(&self, key: &str, data: Vec<u8>, if_none_match: bool) -> Result<()> {
        let cond = if if_none_match {
            PutCond::IfNoneMatch
        } else {
            PutCond::None
        };
        self.put_object_cond(key, data, cond).await.map(|_| ())
    }

    /// Conditional write of a small object. Returns the new ETag when the
    /// provider sends one. A `Conflict` can also mean that our own earlier
    /// attempt landed and only its response was lost, so callers that care
    /// read the object back and compare bytes.
    pub async fn put_object_cond(
        &self,
        key: &str,
        data: Vec<u8>,
        cond: PutCond<'_>,
    ) -> Result<Option<String>> {
        // Emulate a precondition the provider ignores. Racy by nature, but
        // it still refuses the common, non-concurrent case.
        match cond {
            PutCond::IfNoneMatch if !self.if_none_match.load(Ordering::Relaxed) => {
                if self.head_object(key).await?.is_some() {
                    return Err(S3Error::Conflict);
                }
                return self.raw_put(&self.client, key, &data, PutCond::None).await;
            }
            PutCond::IfMatch(etag) if !self.if_match.load(Ordering::Relaxed) => {
                match self.head_object(key).await? {
                    Some((Some(current), _)) if current == etag => {}
                    _ => return Err(S3Error::Conflict),
                }
                return self.raw_put(&self.client, key, &data, PutCond::None).await;
            }
            _ => {}
        }
        self.raw_put(&self.client, key, &data, cond).await
    }

    async fn raw_put(
        &self,
        client: &Client,
        key: &str,
        data: &[u8],
        cond: PutCond<'_>,
    ) -> Result<Option<String>> {
        with_retry(3, || async {
            let mut req = client
                .put_object()
                .bucket(&self.bucket)
                .key(key)
                .body(data.to_vec().into());
            match cond {
                PutCond::None => {}
                PutCond::IfNoneMatch => req = req.if_none_match("*"),
                PutCond::IfMatch(etag) => req = req.if_match(etag),
            }
            let resp = req.send().await.map_err(map_put_err)?;
            Ok(resp.e_tag().filter(|t| !t.is_empty()).map(str::to_string))
        })
        .await
    }

    /// Upload a file blob. There is no fixed timeout (see `blob_client`), but
    /// each attempt must finish at 64 KiB/s plus two minutes: that ends a
    /// request whose body the server took without ever answering.
    pub async fn put_blob(&self, key: &str, data: Vec<u8>) -> Result<()> {
        let limit = Duration::from_secs(120 + data.len() as u64 / (64 * 1024));
        with_retry(3, || async {
            let send = self
                .blob_client
                .put_object()
                .bucket(&self.bucket)
                .key(key)
                .body(data.clone().into())
                .send();
            match tokio::time::timeout(limit, send).await {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(err)) => Err(map_put_err(err)),
                Err(_) => Err(S3Error::Operation(format!(
                    "no answer from the storage provider within {} s",
                    limit.as_secs()
                ))),
            }
        })
        .await
    }

    async fn get_capped(
        &self,
        client: &Client,
        key: &str,
        max: u64,
    ) -> Result<(Vec<u8>, Option<String>)> {
        with_retry(3, || async {
            let resp = client
                .get_object()
                .bucket(&self.bucket)
                .key(key)
                .send()
                .await
                .map_err(|err| {
                    if is_not_found(&err) {
                        S3Error::NotFound(key.to_string())
                    } else {
                        S3Error::Operation(detailed_error(&err))
                    }
                })?;
            let etag = resp.e_tag().filter(|t| !t.is_empty()).map(str::to_string);
            read_body_capped(resp.content_length(), resp.body, key, max)
                .await
                .map(|bytes| (bytes, etag))
        })
        .await
    }

    /// Download a small object (manifest, lock, history).
    pub async fn get_object(&self, key: &str) -> Result<Vec<u8>> {
        Ok(self
            .get_capped(&self.client, key, MAX_SMALL_OBJECT)
            .await?
            .0)
    }

    /// Download a lock record with its ETag, capped at `MAX_LOCK_OBJECT`.
    pub async fn get_lock_tagged(&self, key: &str) -> Result<(Vec<u8>, Option<String>)> {
        self.get_capped(&self.client, key, MAX_LOCK_OBJECT).await
    }

    /// Download a small object with its ETag (None when the provider sends
    /// no ETag).
    pub async fn get_object_tagged(&self, key: &str) -> Result<(Vec<u8>, Option<String>)> {
        self.get_capped(&self.client, key, MAX_SMALL_OBJECT).await
    }

    /// Download a file blob, refusing anything larger than `max` bytes before
    /// it is read into memory.
    pub async fn get_blob(&self, key: &str, max: u64) -> Result<Vec<u8>> {
        Ok(self.get_capped(&self.blob_get_client, key, max).await?.0)
    }

    /// Conditional GET: returns (data, etag) if the object changed since the
    /// given etag, or None if unchanged (304). Returns NotFound if missing.
    /// The etag is None when the provider sends none.
    pub async fn get_object_if_changed(
        &self,
        key: &str,
        etag: Option<&str>,
    ) -> Result<Option<(Vec<u8>, Option<String>)>> {
        let mut req = self.client.get_object().bucket(&self.bucket).key(key);

        if let Some(tag) = etag {
            req = req.if_none_match(tag);
        }

        match req.send().await {
            Ok(resp) => {
                let new_etag = resp.e_tag().filter(|t| !t.is_empty()).map(str::to_string);
                let bytes =
                    read_body_capped(resp.content_length(), resp.body, key, MAX_SMALL_OBJECT)
                        .await?;
                Ok(Some((bytes, new_etag)))
            }
            Err(err) => {
                if is_not_modified(&err) {
                    Ok(None)
                } else if is_not_found(&err) {
                    Err(S3Error::NotFound(key.to_string()))
                } else {
                    Err(S3Error::Operation(detailed_error(&err)))
                }
            }
        }
    }

    /// Delete a key.
    pub async fn delete_object(&self, key: &str) -> Result<()> {
        self.client
            .delete_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .map_err(|e| S3Error::Operation(detailed_error(&e)))?;

        Ok(())
    }

    /// Delete a key only if it still has this ETag (412 → `Conflict`). Falls
    /// back to HEAD-then-delete when the provider ignores `If-Match`.
    pub async fn delete_object_if_match(&self, key: &str, etag: &str) -> Result<()> {
        if !self.if_match.load(Ordering::Relaxed) {
            return match self.head_object(key).await? {
                Some((Some(current), _)) if current == etag => self.delete_object(key).await,
                None => Ok(()),
                _ => Err(S3Error::Conflict),
            };
        }
        match self
            .client
            .delete_object()
            .bucket(&self.bucket)
            .key(key)
            .if_match(etag)
            .send()
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if is_not_found(&err) => Ok(()),
            Err(err) => Err(map_put_err(err)),
        }
    }

    /// List all keys matching a prefix.
    pub async fn list_objects(&self, prefix: &str) -> Result<Vec<String>> {
        Ok(self
            .list_objects_with_last_modified(prefix)
            .await?
            .into_iter()
            .map(|(k, _)| k)
            .collect())
    }

    /// True if at least one key starts with `prefix`.
    pub async fn any_object_with_prefix(&self, prefix: &str) -> Result<bool> {
        let resp = self
            .client
            .list_objects_v2()
            .bucket(&self.bucket)
            .prefix(prefix)
            .max_keys(1)
            .send()
            .await
            .map_err(|e| S3Error::Operation(detailed_error(&e)))?;
        Ok(!resp.contents().is_empty())
    }

    /// List keys + their last-modified timestamps (server time).
    pub async fn list_objects_with_last_modified(
        &self,
        prefix: &str,
    ) -> Result<Vec<(String, Option<DateTime<Utc>>)>> {
        let mut out = Vec::new();
        let mut continuation_token: Option<String> = None;
        // A truncated page must name a token not seen before. Without that
        // check, a broken or hostile provider keeps the listing going for
        // ever and the key list grows without limit.
        let mut seen_tokens = std::collections::HashSet::new();

        loop {
            let mut req = self
                .client
                .list_objects_v2()
                .bucket(&self.bucket)
                .prefix(prefix);

            if let Some(token) = &continuation_token {
                req = req.continuation_token(token);
            }

            let resp = req
                .send()
                .await
                .map_err(|e| S3Error::Operation(detailed_error(&e)))?;

            for obj in resp.contents() {
                if let Some(key) = obj.key() {
                    let last_modified = obj
                        .last_modified()
                        .and_then(|t| DateTime::<Utc>::from_timestamp(t.secs(), 0));
                    out.push((key.to_string(), last_modified));
                }
            }

            if resp.is_truncated() == Some(true) {
                match resp.next_continuation_token() {
                    Some(token) if seen_tokens.insert(token.to_string()) => {
                        continuation_token = Some(token.to_string());
                    }
                    _ => {
                        return Err(S3Error::Operation(
                            "The storage provider sent a file listing that never ends \
                             (a truncated page with no new continuation token)."
                                .into(),
                        ))
                    }
                }
            } else {
                break;
            }
        }

        Ok(out)
    }

    /// HEAD a key: `Some((etag, last_modified))`, or None when it is missing.
    pub async fn head_object(
        &self,
        key: &str,
    ) -> Result<Option<(Option<String>, Option<DateTime<Utc>>)>> {
        match self
            .client
            .head_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
        {
            Ok(resp) => Ok(Some((
                resp.e_tag().filter(|t| !t.is_empty()).map(str::to_string),
                resp.last_modified()
                    .and_then(|t| DateTime::<Utc>::from_timestamp(t.secs(), 0)),
            ))),
            Err(err) => {
                if is_not_found(&err) {
                    Ok(None)
                } else {
                    Err(S3Error::Operation(detailed_error(&err)))
                }
            }
        }
    }

    /// Check whether a key exists using a HEAD request.
    pub async fn object_exists(&self, key: &str) -> Result<bool> {
        Ok(self.head_object(key).await?.is_some())
    }

    /// The provider's current time: write a probe object and read its
    /// LastModified. Used where a wrong local clock could delete data (GC).
    /// Each call uses its own key: a teammate's probe at the same moment
    /// must not delete ours before we read it.
    pub async fn server_now(&self) -> Result<DateTime<Utc>> {
        let key = &format!(".kerveros/.clock-probe-{}", uuid::Uuid::new_v4().simple());
        self.raw_put(&self.client, key, b"t", PutCond::None).await?;
        let lm = self.head_object(key).await?.and_then(|(_, lm)| lm);
        let _ = self.delete_object(key).await;
        lm.ok_or_else(|| {
            S3Error::Operation("the storage provider sent no LastModified time".to_string())
        })
    }

    /// Test the connection: list the bucket, write a probe object, and probe
    /// whether the provider enforces `If-None-Match` and `If-Match`. The
    /// result is kept in this client and returned.
    pub async fn test_connection(&self) -> Result<Capabilities> {
        self.client
            .list_objects_v2()
            .bucket(&self.bucket)
            .max_keys(1)
            .send()
            .await
            .map_err(|e| S3Error::Operation(detailed_error(&e)))?;

        // Its own key for each call: a teammate connecting at the same moment
        // deletes only their own probe, never ours mid-check.
        let probe_key = &format!(
            ".kerveros/.connection-test-{}",
            uuid::Uuid::new_v4().simple()
        );
        self.raw_put(&self.client, probe_key, b"ok", PutCond::None)
            .await
            .map_err(|e| match e {
                S3Error::Operation(msg) => S3Error::Operation(format!(
                    "Bucket is readable but not writable. Check your IAM permissions. ({})",
                    msg
                )),
                other => other,
            })?;

        // The probe object exists now, so both conditional writes below must
        // be refused with 412. Anything else means the header is ignored or
        // not supported.
        let if_none_match = matches!(
            self.raw_put(&self.client, probe_key, b"no", PutCond::IfNoneMatch)
                .await,
            Err(S3Error::Conflict)
        );
        let if_match = matches!(
            self.raw_put(
                &self.client,
                probe_key,
                b"no",
                PutCond::IfMatch("\"kerveros-probe-mismatch\"")
            )
            .await,
            Err(S3Error::Conflict)
        );
        let _ = self.delete_object(probe_key).await;

        self.if_none_match.store(if_none_match, Ordering::Relaxed);
        self.if_match.store(if_match, Ordering::Relaxed);
        Ok(self.capabilities())
    }

    /// Append a line to a JSONL object (lock history), keeping the last 200
    /// lines. Uses the object's ETag so two clients appending at once do not
    /// drop each other's line.
    pub async fn append_line(&self, key: &str, line: &str) -> Result<()> {
        const MAX_HISTORY_LINES: usize = 200;
        for _ in 0..5 {
            let (mut content, etag) = match self.get_object_tagged(key).await {
                Ok((data, etag)) => (
                    String::from_utf8(data).map_err(|e| S3Error::Operation(e.to_string()))?,
                    etag,
                ),
                Err(S3Error::NotFound(_)) => (String::new(), None),
                Err(e) => return Err(e),
            };
            let existed = !content.is_empty() || etag.is_some();

            content.push_str(line);
            content.push('\n');
            let lines: Vec<&str> = content.lines().collect();
            if lines.len() > MAX_HISTORY_LINES {
                content = lines[lines.len() - MAX_HISTORY_LINES..].join("\n");
                content.push('\n');
            }
            let bytes = content.into_bytes();

            let cond = match (&etag, existed) {
                (Some(tag), _) => PutCond::IfMatch(tag),
                (None, false) => PutCond::IfNoneMatch,
                (None, true) => PutCond::None,
            };
            match self.put_object_cond(key, bytes.clone(), cond).await {
                Ok(_) => return Ok(()),
                Err(S3Error::Conflict) => {
                    // Our own retried write may have landed.
                    if let Ok(now) = self.get_object(key).await {
                        if now == bytes {
                            return Ok(());
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(e) => return Err(e),
            }
        }
        Err(S3Error::Operation(
            "history kept changing while appending".to_string(),
        ))
    }
}

/// Read a response body, refusing anything larger than `max` bytes. The
/// declared length is checked first; the running count guards providers that
/// send no length or a wrong one.
async fn read_body_capped(
    declared: Option<i64>,
    mut body: aws_sdk_s3::primitives::ByteStream,
    key: &str,
    max: u64,
) -> Result<Vec<u8>> {
    if let Some(len) = declared {
        if len > 0 && len as u64 > max {
            return Err(S3Error::TooLarge(key.to_string(), max));
        }
    }
    let mut out = Vec::with_capacity(declared.unwrap_or(0).clamp(0, 1 << 20) as usize);
    while let Some(chunk) = body
        .try_next()
        .await
        .map_err(|e| S3Error::Operation(format!("Failed to read response body: {}", e)))?
    {
        if out.len() as u64 + chunk.len() as u64 > max {
            return Err(S3Error::TooLarge(key.to_string(), max));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Check if an SDK error is a 412 PreconditionFailed response.
fn is_precondition_failed<E: std::fmt::Debug>(err: &SdkError<E>) -> bool {
    if let SdkError::ServiceError(service_err) = err {
        return service_err.raw().status().as_u16() == 412;
    }
    false
}

/// Check if an SDK error is a 304 Not Modified response.
fn is_not_modified<E: std::fmt::Debug>(err: &SdkError<E>) -> bool {
    if let SdkError::ServiceError(service_err) = err {
        return service_err.raw().status().as_u16() == 304;
    }
    false
}

/// Check if an SDK error indicates the object was not found (404 / NoSuchKey).
fn is_not_found<E: std::fmt::Debug>(err: &SdkError<E>) -> bool {
    if let SdkError::ServiceError(service_err) = err {
        return service_err.raw().status().as_u16() == 404;
    }
    false
}

/// Map an HTTP status code to a user-friendly hint. Returns `None` for codes
/// that don't have a specific suggestion.
fn friendly_status_hint(status: u16) -> Option<&'static str> {
    match status {
        403 => Some("Access denied. Check that your access key and secret key are correct."),
        404 => Some("Resource not found. The bucket or file may have been deleted."),
        409 => Some("Conflict. Another user may be editing this file."),
        413 => Some("File too large for the storage provider."),
        429 => Some("Too many requests. Please wait and try again."),
        500 | 502 | 503 => Some("Storage service temporarily unavailable. Please try again."),
        _ => None,
    }
}

/// Extract a detailed error message from an SDK error.
fn detailed_error<E: std::fmt::Debug>(err: &SdkError<E>) -> String {
    match err {
        SdkError::ServiceError(service_err) => {
            let status = service_err.raw().status().as_u16();
            if let Some(hint) = friendly_status_hint(status) {
                return format!("HTTP {} — {}", status, hint);
            }
            let body = service_err
                .raw()
                .body()
                .bytes()
                .map(|b| String::from_utf8_lossy(b).to_string())
                .unwrap_or_default();
            format!(
                "HTTP {} — {}",
                status,
                if body.is_empty() {
                    format!("{:?}", service_err.err())
                } else {
                    body
                }
            )
        }
        SdkError::DispatchFailure(e) => format!("Connection failed: {:?}", e),
        SdkError::TimeoutError(_) => {
            "Connection timed out. Check your network and endpoint URL.".to_string()
        }
        other => format!("{}", other),
    }
}
