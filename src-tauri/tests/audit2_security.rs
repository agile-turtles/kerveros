// SPDX-License-Identifier: GPL-3.0-or-later
//! Second security audit (2026-12-21) of the Rust backend. Each test asserts
//! the CORRECT behaviour, so it fails on the audited commit and passes once
//! the defect is fixed. The test names carry the finding ids of the report.
//!
//! - `s1_*`, `s2_*`, `s5_*`: no Docker (pure, or a fake S3 server on a local
//!   socket).
//! - `s3_*`, `s4_*`: need Docker (versitygw through testcontainers), like
//!   the `sync_*` suites.
//!
//! Run: `cargo test --test audit2_security -- --nocapture`

mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::spawn_s3;
use kerveros_lib::crypto;
use kerveros_lib::locks::{LockFile, LockType};
use kerveros_lib::s3::{BucketConfig, S3Client};
use kerveros_lib::sync::{FileStatus, SyncConfig, SyncEngine};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const PASS: &str = "shared-passphrase";

/// A test against a fresh versitygw container (Docker).
macro_rules! t_docker {
    ($n:ident, $fix:ident, $b:block) => {
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn $n() {
            let $fix = spawn_s3().await;
            $b
        }
    };
}

fn key() -> [u8; 32] {
    static KEY: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    *KEY.get_or_init(|| crypto::derive_master_key(PASS, &[42u8; 16]).unwrap())
}

fn engine_at(b: &BucketConfig, name: &str, dir: &Path) -> SyncEngine {
    SyncEngine::new(
        S3Client::new(b.clone()).unwrap(),
        key(),
        SyncConfig {
            display_name: name.into(),
            owner_id: uuid::Uuid::new_v4().to_string(),
            default_lock_type: LockType::Timed,
            default_ttl_hours: 2,
            local_cache_dir: dir.to_path_buf(),
            state_dir: dir.to_path_buf(),
        },
    )
}

fn tmp() -> PathBuf {
    tempfile::tempdir().unwrap().keep()
}

fn put(dir: &Path, name: &str, data: &[u8]) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, data).unwrap();
    p
}

/// A minimal S3 endpoint on a local socket that answers every request with
/// `respond(method, path)`. Counts the requests it served.
async fn fake_s3(
    respond: impl Fn(&str, &str) -> (u16, String) + Send + Sync + 'static,
) -> (BucketConfig, Arc<AtomicUsize>) {
    let respond = Arc::new(respond);
    let hits = Arc::new(AtomicUsize::new(0));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let served = Arc::clone(&hits);
    tokio::spawn(async move {
        loop {
            let Ok((mut c, _)) = l.accept().await else {
                return;
            };
            let respond = Arc::clone(&respond);
            let served = Arc::clone(&served);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut t = [0u8; 4096];
                loop {
                    let n = c.read(&mut t).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&t[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf).to_string();
                let mut it = head.split(' ');
                let (m, p) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
                let (status, body) = respond(m, p);
                served.fetch_add(1, Ordering::Relaxed);
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = c.write_all(resp.as_bytes()).await;
                let _ = c.shutdown().await;
            });
        }
    });
    (
        BucketConfig {
            endpoint: format!("http://127.0.0.1:{port}"),
            bucket: "kerveros-test".into(),
            access_key: "AKIDEXAMPLE".into(),
            secret_key: "secret".into(),
            region: "us-east-1".into(),
        },
        hits,
    )
}

// ---------- S1: a listing that never ends ----------

/// S1. A provider (or a broken S3-compatible server) that answers every
/// ListObjectsV2 page with `IsTruncated=true` and no `NextContinuationToken`
/// keeps `list_objects_with_last_modified` looping for ever: it restarts the
/// listing with no token, pushes every page into one Vec, and never returns.
/// `list_files` (every refresh), GC (under the manifest lock) and the lock
/// sweep all go through it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s1_a_listing_that_never_ends_is_refused() {
    let page = r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>kerveros-test</Name><Prefix>.kerveros/locks/</Prefix><KeyCount>1</KeyCount><MaxKeys>1000</MaxKeys><IsTruncated>true</IsTruncated><Contents><Key>.kerveros/locks/0123456789ab.lock</Key><LastModified>2026-12-01T00:00:00.000Z</LastModified><ETag>"e"</ETag><Size>10</Size><StorageClass>STANDARD</StorageClass></Contents></ListBucketResult>"#;
    let (b, hits) = fake_s3(move |_, _| (200, page.to_string())).await;
    let s3 = S3Client::new(b).unwrap();
    let r =
        tokio::time::timeout(Duration::from_secs(10), s3.list_objects(".kerveros/locks/")).await;
    assert!(
        r.is_ok(),
        "list_objects never returned: after 10 s it had sent {} list requests and was still \
         collecting keys (IsTruncated=true without a continuation token restarts the listing)",
        hits.load(Ordering::Relaxed)
    );
}

// ---------- S2: lock TTL from setup_bucket ----------

/// S2. `setup_bucket` stores `default_ttl_hours` without the 1..=168 check
/// that `update_config` applies, and `LockFile::new_timed` does unchecked
/// chrono arithmetic. A TTL out of range panics on checkout, or creates a
/// lock that is expired at birth (any teammate may take it over at once).
#[test]
fn s2_lock_ttl_out_of_range_neither_panics_nor_is_born_expired() {
    let huge = std::panic::catch_unwind(|| {
        LockFile::new_timed("0123456789ab", "Alice", 3_000_000_000);
    });
    assert!(
        huge.is_ok(),
        "LockFile::new_timed panicked on a TTL of 3e9 hours (DateTime + TimeDelta overflow)"
    );
    let max = std::panic::catch_unwind(|| {
        LockFile::new_timed("0123456789ab", "Alice", i64::MAX);
    });
    assert!(
        max.is_ok(),
        "LockFile::new_timed panicked on i64::MAX hours (TimeDelta::hours out of bounds)"
    );
    let negative = LockFile::new_timed("0123456789ab", "Alice", -48);
    assert!(
        !negative.is_expired(),
        "a lock created with a TTL of -48 h is already expired, so a teammate can take it over \
         while its holder edits"
    );
}

// ---------- S3: lock objects of any size up to 64 MiB ----------

// S3. Lock files are tiny (~250 bytes), but `list_files` reads every
// `.kerveros/locks/*` object with the 64 MiB small-object cap and keeps ALL
// bodies in one Vec before it parses any (`buffer_unordered(32).collect()`).
// Anyone with bucket write access (no passphrase needed: locks are
// plaintext) can plant N objects of 64 MiB, and every client's refresh then
// holds N x 64 MiB at once. Here one padded 2 MiB lock is enough to show
// that a lock body far beyond any real lock is downloaded and trusted.
t_docker!(
    s3_list_files_trusts_lock_objects_far_beyond_lock_size,
    fix,
    {
        let a = engine_at(&fix.bucket, "Alice", &tmp());
        let id = a
            .upload_file(&put(&tmp(), "doc.txt", b"content"), None)
            .await
            .unwrap();
        let lock = LockFile::new_timed(&id, "Mallory", 2).with_owner("mallory");
        let padded = format!("{}{}", lock.to_json().unwrap(), " ".repeat(2 * 1024 * 1024));
        S3Client::new(fix.bucket.clone())
            .unwrap()
            .put_object(
                &format!(".kerveros/locks/{id}.lock"),
                padded.into_bytes(),
                false,
            )
            .await
            .unwrap();
        let files = a.list_files().await.unwrap();
        let f = files.iter().find(|f| f.file_id == id).unwrap();
        assert!(
            !matches!(f.status, FileStatus::LockedByOther { .. }),
            "list_files downloaded a 2 MiB lock object and used it ({:?}); lock reads must be \
         capped near lock size and parsed one by one",
            f.status
        );
    }
);

// ---------- S4: backup folders ----------

// S4. `backup_all` creates its folders with `tokio::fs::create_dir_all`
// (0755 under the usual umask), not `local::create_private_dir` (0700).
// The files are 0600, but any local user can list the folders and read the
// decrypted file and folder names, which the app treats as secret.
#[cfg(unix)]
t_docker!(s4_backup_folders_are_private, fix, {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    a.upload_file(
        &put(&tmp(), "patient-maria-hiv.pdf", b"result"),
        Some("Clinic"),
    )
    .await
    .unwrap();
    let out = tmp().join("backup");
    let report = a.backup_all(&out).await.unwrap();
    assert_eq!(report.saved.len(), 1);
    for dir in [out.join("Clinic"), out.join("_kerveros")] {
        assert_eq!(
            mode(&dir) & 0o077,
            0,
            "{} is {:o}: other local users can list the decrypted names in it",
            dir.display(),
            mode(&dir)
        );
    }
});

// ---------- S5: shell open scope ----------

/// S5. D8 narrowed `plugins.shell.open` to the app's own pages, and
/// `links.test.ts` asserts that `https://github.com/someone-else/kerveros`
/// is refused. The path class allows `.` and `/`, so dot segments walk out
/// of the repo: the browser opens `github.com/someone-else/kerveros`.
#[test]
fn s5_shell_open_scope_refuses_dot_segments() {
    let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    let validator = conf["plugins"]["shell"]["open"].as_str().unwrap();
    // tauri-plugin-shell 2.6 wraps the configured regex in ^...$.
    let allowed = regex::Regex::new(&format!("^{validator}$")).unwrap();
    for url in [
        "https://github.com/agile-turtles/kerveros/../../someone-else/kerveros",
        "https://github.com/agile-turtles/kerveros/%2e%2e/%2e%2e/someone-else/kerveros",
    ] {
        assert!(
            !allowed.is_match(url),
            "the shell open scope allows {url}, which a browser opens as \
             https://github.com/someone-else/kerveros"
        );
    }
}
