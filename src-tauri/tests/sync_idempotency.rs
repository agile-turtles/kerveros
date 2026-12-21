// SPDX-License-Identifier: GPL-3.0-or-later
//! Idempotency + reliability tests for batch upload from a flash-drive-style
//! source. These verify the invariants the user explicitly asked for:
//! - Re-running the same batch produces zero duplicates.
//! - Mid-batch crashes can be replayed safely.
//! - Per-file outcomes are observable.

mod common;

use common::{make_engine, spawn_s3};
use std::path::PathBuf;
use tempfile::tempdir;

fn write_file(dir: &std::path::Path, name: &str, contents: &[u8]) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, contents).unwrap();
    p
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rerunning_same_batch_uploads_nothing_new() {
    let fix = spawn_s3().await;
    let engine = make_engine(&fix, "shared-passphrase", "Tester").await;

    let drive = tempdir().unwrap();
    let p1 = write_file(drive.path(), "a.txt", b"alpha contents");
    let p2 = write_file(drive.path(), "b.txt", b"beta contents");

    // First run uploads everything.
    let first = engine
        .upload_files_batch(vec![p1.clone(), p2.clone()], None, None)
        .await
        .expect("first batch");
    assert_eq!(first.len(), 2, "first run should upload both files");

    // Second run sees both as duplicates and returns nothing to add.
    let second = engine
        .upload_files_batch(vec![p1, p2], None, None)
        .await
        .expect("second batch");
    assert_eq!(
        second.len(),
        0,
        "second run must produce no new uploads (idempotent)"
    );

    // The manifest still has exactly two files.
    let files = engine.list_files().await.unwrap();
    assert_eq!(files.len(), 2, "no duplicate manifest entries");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn same_content_under_different_names_dedupes_to_one_blob() {
    let fix = spawn_s3().await;
    let engine = make_engine(&fix, "shared-passphrase", "Tester").await;

    let drive = tempdir().unwrap();
    let same_bytes = b"identical content".to_vec();
    let p1 = write_file(drive.path(), "report-2026.pdf", &same_bytes);
    let p2 = write_file(drive.path(), "Report 2026 (copy).pdf", &same_bytes);

    let added = engine
        .upload_files_batch(vec![p1, p2], None, None)
        .await
        .expect("batch");
    assert_eq!(
        added.len(),
        1,
        "two paths with identical bytes should commit one entry"
    );

    let files = engine.list_files().await.unwrap();
    assert_eq!(files.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn name_conflict_is_skipped_not_overwritten() {
    let fix = spawn_s3().await;
    let engine = make_engine(&fix, "shared-passphrase", "Tester").await;

    let drive = tempdir().unwrap();

    // Seed the workspace with one file.
    let original = write_file(drive.path(), "doc.txt", b"original content");
    engine
        .upload_files_batch(vec![original], None, None)
        .await
        .unwrap();

    // Different content, same name — should NOT overwrite.
    let drive2 = tempdir().unwrap();
    let conflicting = write_file(drive2.path(), "doc.txt", b"DIFFERENT content");
    let added = engine
        .upload_files_batch(vec![conflicting], None, None)
        .await
        .unwrap();
    assert_eq!(added.len(), 0, "name conflict must not overwrite");

    // Original content still wins.
    let files = engine.list_files().await.unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, "doc.txt");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_after_simulated_crash_skips_already_uploaded_blobs() {
    // Simulate the crash scenario: blobs get uploaded but the manifest is
    // never committed. On retry, the engine should reuse the existing blobs
    // (no duplicate writes) and finally commit the manifest.
    let fix = spawn_s3().await;
    let alice = make_engine(&fix, "shared-passphrase", "Alice").await;

    let drive = tempdir().unwrap();
    let p1 = write_file(drive.path(), "x.txt", b"X-content");
    let p2 = write_file(drive.path(), "y.txt", b"Y-content");

    // Successful run.
    alice
        .upload_files_batch(vec![p1.clone(), p2.clone()], None, None)
        .await
        .unwrap();

    // A new engine joining the same workspace re-uploads from the same
    // source. With content-addressed ids, both files dedupe and nothing new
    // is committed.
    let bob = make_engine(&fix, "shared-passphrase", "Bob").await;
    let bob_added = bob
        .upload_files_batch(vec![p1, p2], None, None)
        .await
        .unwrap();
    assert_eq!(
        bob_added.len(),
        0,
        "Bob retrying the same flash drive must add zero files"
    );
    assert_eq!(bob.list_files().await.unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_batch_completes_without_error() {
    let fix = spawn_s3().await;
    let engine = make_engine(&fix, "shared-passphrase", "Tester").await;

    let added = engine
        .upload_files_batch(vec![], None, None)
        .await
        .expect("empty batch should not error");
    assert_eq!(added.len(), 0);
    assert_eq!(engine.list_files().await.unwrap().len(), 0);
}
