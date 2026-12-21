// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared S3 testcontainer fixture for sync-engine integration tests.
//!
//! Each call to [`spawn_s3`] starts a fresh Versity S3 Gateway container
//! (POSIX backend), pre-creates the test bucket, and returns the connection
//! details. The container is stopped when the returned [`S3Fixture`] is
//! dropped.
//!
//! Requires Docker. Tests fail with a clear error if Docker is unavailable,
//! which is the desired behavior in CI; locally, run `open -a Docker` first.

#![allow(dead_code)] // common helpers shared across multiple test binaries

use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use kerveros_lib::s3::{BucketConfig, S3Client};
use kerveros_lib::sync::{SyncConfig, SyncEngine};
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};

const S3_ACCESS_KEY: &str = "kerveros-test";
const S3_SECRET_KEY: &str = "kerveros-test-password";
const S3_BUCKET: &str = "kerveros-test";
const S3_PORT: u16 = 7070;

pub struct S3Fixture {
    pub container: ContainerAsync<GenericImage>,
    pub bucket: BucketConfig,
}

pub async fn spawn_s3() -> S3Fixture {
    // Versity S3 Gateway, not MinIO: MinIO stopped publishing community images
    // (Docker Hub `minio/minio` went away mid-2026, and quay.io/minio/minio
    // has refused anonymous pulls since 2026-10-02). versitygw is Apache-2.0,
    // pulls anonymously from Docker Hub (~60 MB), enforces SigV4, and covers
    // everything the sync engine relies on: conditional PUT
    // (`If-None-Match: *` -> 412), conditional GET (`If-None-Match: <etag>`
    // -> 304), ETags, 404s, ListObjectsV2 pagination with LastModified.
    let image = GenericImage::new("versity/versitygw", "v1.8.0")
        .with_exposed_port(S3_PORT.tcp())
        .with_wait_for(WaitFor::message_on_stdout("listening on"))
        .with_cmd(vec![
            "--access",
            S3_ACCESS_KEY,
            "--secret",
            S3_SECRET_KEY,
            "--port",
            ":7070",
            "posix",
            "/tmp",
        ]);

    let container = image
        .start()
        .await
        .expect("start versitygw (is Docker running?)");
    let port = container.get_host_port_ipv4(S3_PORT).await.expect("port");

    let bucket = BucketConfig {
        endpoint: format!("http://127.0.0.1:{}", port),
        bucket: S3_BUCKET.into(),
        access_key: S3_ACCESS_KEY.into(),
        secret_key: S3_SECRET_KEY.into(),
        region: "us-east-1".into(),
    };

    create_bucket(&bucket).await;
    seed_salt(&bucket).await;
    S3Fixture { container, bucket }
}

/// Seed the well-known `.kerveros/salt` object so every engine in this test
/// run derives the same master key. Production would generate this on first
/// setup; we pre-seed it for determinism.
async fn seed_salt(cfg: &BucketConfig) {
    let s3 = S3Client::new(cfg.clone()).expect("s3 client");
    s3.put_object(".kerveros/salt", vec![42u8; 16], true)
        .await
        .or_else(|e| match e {
            kerveros_lib::s3::S3Error::Conflict => Ok(()),
            other => Err(other),
        })
        .expect("seed salt");
}

async fn create_bucket(cfg: &BucketConfig) {
    let creds = Credentials::new(
        &cfg.access_key,
        &cfg.secret_key,
        None,
        None,
        "kerveros-test",
    );
    let s3_config = aws_sdk_s3::Config::builder()
        .behavior_version(BehaviorVersion::latest())
        .endpoint_url(&cfg.endpoint)
        .region(Region::new(cfg.region.clone()))
        .credentials_provider(creds)
        .force_path_style(true)
        .build();
    let client = aws_sdk_s3::Client::from_conf(s3_config);

    // The API can lag the readiness marker by a moment. Retry the
    // create-bucket call briefly.
    let mut last_err = None;
    for _ in 0..10 {
        match client.create_bucket().bucket(&cfg.bucket).send().await {
            Ok(_) => return,
            Err(e) => {
                let s = format!("{:?}", e);
                if s.contains("BucketAlreadyOwnedByYou") || s.contains("BucketAlreadyExists") {
                    return;
                }
                last_err = Some(s);
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
    }
    panic!("could not create test bucket: {:?}", last_err);
}

/// Build a SyncEngine against the fixture, using the given passphrase as the
/// shared workspace key. Each call also creates a fresh local cache dir.
pub async fn make_engine(fix: &S3Fixture, passphrase: &str, display_name: &str) -> SyncEngine {
    let s3 = S3Client::new(fix.bucket.clone()).expect("s3 client");
    // Match what setup_bucket does: derive the master key from a deterministic
    // salt so two engines pointing at the same bucket can both decrypt.
    let salt = [42u8; 16];
    let master_key =
        kerveros_lib::crypto::derive_master_key(passphrase, &salt).expect("derive key");
    let workspace = tempfile::tempdir().expect("tempdir").keep();
    let cfg = SyncConfig {
        display_name: display_name.into(),
        owner_id: uuid::Uuid::new_v4().to_string(),
        default_lock_type: kerveros_lib::locks::LockType::Indefinite,
        default_ttl_hours: 24,
        local_cache_dir: workspace.clone(),
        state_dir: workspace,
    };
    SyncEngine::new(s3, master_key, cfg)
}
