// SPDX-License-Identifier: GPL-3.0-or-later
// This test requires a running S3-compatible endpoint.
// Skip in CI unless S3_TEST_ENDPOINT is set.
// Run locally with:
//   S3_TEST_ENDPOINT=https://fly.storage.tigris.dev \
//   S3_TEST_BUCKET=your-bucket \
//   S3_TEST_ACCESS_KEY=... \
//   S3_TEST_SECRET_KEY=... \
//   cargo test integration -- --nocapture

#[cfg(test)]
mod integration {
    use kerveros_lib::crypto;
    use kerveros_lib::locks::LockType;
    use kerveros_lib::s3::{BucketConfig, S3Client};
    use kerveros_lib::sync::{SyncConfig, SyncEngine};

    fn get_test_config() -> Option<BucketConfig> {
        let endpoint = std::env::var("S3_TEST_ENDPOINT").ok()?;
        Some(BucketConfig {
            endpoint,
            bucket: std::env::var("S3_TEST_BUCKET").unwrap_or("test".into()),
            access_key: std::env::var("S3_TEST_ACCESS_KEY").unwrap_or("minioadmin".into()),
            secret_key: std::env::var("S3_TEST_SECRET_KEY").unwrap_or("minioadmin".into()),
            region: "auto".into(),
        })
    }

    #[tokio::test]
    async fn test_full_workflow() {
        let Some(bucket_config) = get_test_config() else {
            eprintln!("Skipping integration test: S3_TEST_ENDPOINT not set");
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let s3 = S3Client::new(bucket_config).unwrap();
        let salt = [0u8; 16];
        let master_key = crypto::derive_master_key("test-passphrase", &salt).unwrap();

        let config = SyncConfig {
            owner_id: "integration-test".into(),
            display_name: "Test User".into(),
            default_lock_type: LockType::Timed,
            default_ttl_hours: 1,
            local_cache_dir: tmp.path().to_path_buf(),
            state_dir: tmp.path().to_path_buf(),
        };

        let engine = SyncEngine::new(s3, master_key, config);

        // Create a test file
        let test_file = tmp.path().join("test.xlsx");
        std::fs::write(&test_file, b"fake excel data").unwrap();

        // Upload
        let file_id = engine.upload_file(&test_file, None).await.unwrap();
        assert!(!file_id.is_empty());

        // List - should show 1 file
        let files = engine.list_files().await.unwrap();
        assert!(files.iter().any(|f| f.file_id == file_id));

        // Checkout
        let local_path = engine.checkout(&file_id, None).await.unwrap().path;
        assert!(local_path.exists());

        // Checkin
        engine.checkin(&file_id).await.unwrap();

        // Force unlock test: lock again, then force unlock
        let _local_path2 = engine.checkout(&file_id, None).await.unwrap();
        engine
            .force_unlock(&file_id, "Test force unlock")
            .await
            .unwrap();

        // Verify history exists
        let history = engine.get_lock_history(&file_id).await.unwrap();
        assert!(!history.is_empty());
    }
}
