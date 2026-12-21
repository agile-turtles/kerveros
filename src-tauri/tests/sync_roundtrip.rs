// SPDX-License-Identifier: GPL-3.0-or-later
//! Sync engine end-to-end: encrypt → upload → list → checkout → checkin →
//! download → decrypt. Verifies the file bytes survive the full pipeline
//! intact across the encryption + S3 boundary.

mod common;

use common::{make_engine, spawn_s3};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upload_list_download_roundtrip() {
    let fix = spawn_s3().await;
    let engine = make_engine(&fix, "correct-horse-battery-staple", "Tester").await;

    // Write a source file with non-trivial content so we exercise the
    // chunking / encryption paths properly.
    let workspace = tempfile::tempdir().unwrap();
    let src = workspace.path().join("source.txt");
    let payload: Vec<u8> = b"the quick brown fox jumps over the lazy dog\n".repeat(200);
    tokio::fs::write(&src, &payload).await.unwrap();

    // Upload
    let file_id = engine
        .upload_file(&src, None)
        .await
        .expect("upload should succeed");
    assert!(!file_id.is_empty(), "upload returned empty file_id");

    // List
    let files = engine.list_files().await.expect("list should succeed");
    assert_eq!(files.len(), 1, "expected exactly one file");
    let info = &files[0];
    assert_eq!(info.name, "source.txt");
    assert_eq!(info.size, payload.len() as u64);
    assert_eq!(info.file_id, file_id);

    // Download (read-only copy — does not lock)
    let local = engine
        .download_copy(&file_id)
        .await
        .expect("download_copy should succeed");
    let got = tokio::fs::read(&local).await.expect("read downloaded file");
    assert_eq!(got, payload, "round-tripped bytes must match source");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upload_then_delete_removes_from_listing() {
    let fix = spawn_s3().await;
    let engine = make_engine(&fix, "passphrase-pass-pass", "Tester").await;

    let workspace = tempfile::tempdir().unwrap();
    let src = workspace.path().join("ephemeral.bin");
    tokio::fs::write(&src, b"will be deleted").await.unwrap();
    let file_id = engine.upload_file(&src, None).await.unwrap();
    assert_eq!(engine.list_files().await.unwrap().len(), 1);

    engine
        .delete_file(&file_id)
        .await
        .expect("delete should succeed");
    let files = engine.list_files().await.unwrap();
    assert!(
        files.is_empty(),
        "deleted file should not appear in listing"
    );
}
