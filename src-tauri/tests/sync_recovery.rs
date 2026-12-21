// SPDX-License-Identifier: GPL-3.0-or-later
//! Robustness: corruption + recovery scenarios. The engine must surface clear
//! errors instead of panicking, and must not lose existing local data when
//! the remote manifest goes bad.

mod common;

use common::{make_engine, spawn_s3};
use kerveros_lib::s3::S3Client;
use kerveros_lib::sync::SyncError;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn corrupted_manifest_returns_clear_error() {
    let fix = spawn_s3().await;
    let alice = make_engine(&fix, "shared-passphrase", "Alice").await;

    // Upload one file so a manifest exists.
    let workspace = tempfile::tempdir().unwrap();
    let src = workspace.path().join("a.txt");
    tokio::fs::write(&src, b"a").await.unwrap();
    alice.upload_file(&src, None).await.unwrap();

    // Now corrupt the manifest object directly.
    let s3 = S3Client::new(fix.bucket.clone()).expect("s3 client");
    s3.put_object(
        ".kerveros/manifest.enc",
        b"GARBAGE-NOT-CIPHERTEXT".to_vec(),
        false,
    )
    .await
    .expect("put corrupted manifest");

    // A fresh engine attempting to list should fail cleanly with the
    // ManifestDecryptionFailed variant — the surface that the UI translates
    // into "Wrong passphrase / corrupted workspace".
    let bob = make_engine(&fix, "shared-passphrase", "Bob").await;
    let err = bob
        .list_files()
        .await
        .expect_err("expected decryption failure");
    assert!(
        matches!(err, SyncError::ManifestDecryptionFailed),
        "expected ManifestDecryptionFailed, got: {err}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_passphrase_fails_to_decrypt_manifest() {
    let fix = spawn_s3().await;

    // First engine sets up the workspace.
    let setup = make_engine(&fix, "the-real-passphrase", "Alice").await;
    let workspace = tempfile::tempdir().unwrap();
    let src = workspace.path().join("private.txt");
    tokio::fs::write(&src, b"top secret").await.unwrap();
    setup.upload_file(&src, None).await.unwrap();

    // Second engine joins with the wrong passphrase. Both engines see the
    // same salt (seeded by the fixture), so the master key is reproducible
    // from the passphrase alone — wrong passphrase → wrong key → AEAD fails.
    let mallory = make_engine(&fix, "wrong-passphrase", "Mallory").await;
    let err = mallory.list_files().await.expect_err("must fail");
    assert!(
        matches!(err, SyncError::ManifestDecryptionFailed),
        "expected ManifestDecryptionFailed, got: {err}"
    );
}
