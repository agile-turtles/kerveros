// SPDX-License-Identifier: GPL-3.0-or-later
//! Two engines pointed at the same S3 bucket exercise the lock-coordination
//! invariant: only one of them may hold an exclusive lock at a time, and the
//! losing engine sees a clear error message.

mod common;

use common::{make_engine, spawn_s3};
use kerveros_lib::locks::LockType;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn second_checkout_fails_while_first_holds_lock() {
    let fix = spawn_s3().await;
    let alice = make_engine(&fix, "shared-passphrase", "Alice").await;
    let bob = make_engine(&fix, "shared-passphrase", "Bob").await;

    // Alice uploads a file
    let workspace = tempfile::tempdir().unwrap();
    let src = workspace.path().join("doc.txt");
    tokio::fs::write(&src, b"hello world").await.unwrap();
    let file_id = alice.upload_file(&src, None).await.unwrap();

    // Alice locks it
    let _alice_path = alice
        .checkout(&file_id, Some(LockType::Indefinite))
        .await
        .expect("Alice should acquire the lock");

    // Bob should fail to lock the same file
    let err = bob
        .checkout(&file_id, Some(LockType::Indefinite))
        .await
        .expect_err("Bob's checkout should be rejected");

    let msg = format!("{err}").to_lowercase();
    assert!(
        msg.contains("lock") || msg.contains("conflict") || msg.contains("alice"),
        "expected a locking-related error, got: {err}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkin_refuses_when_lock_now_belongs_to_someone_else() {
    let fix = spawn_s3().await;
    let alice = make_engine(&fix, "shared-passphrase", "Alice").await;
    let bob = make_engine(&fix, "shared-passphrase", "Bob").await;

    let workspace = tempfile::tempdir().unwrap();
    let src = workspace.path().join("doc.txt");
    tokio::fs::write(&src, b"hello world").await.unwrap();
    let file_id = alice.upload_file(&src, None).await.unwrap();

    // Alice locks it, then Bob breaks the lock (vacation scenario) and takes
    // the file himself.
    let alice_path = alice
        .checkout(&file_id, Some(LockType::Indefinite))
        .await
        .unwrap()
        .path;
    bob.force_unlock(&file_id, "alice is away").await.unwrap();
    bob.checkout(&file_id, Some(LockType::Indefinite))
        .await
        .expect("Bob acquires after force-unlock");

    // Alice edits her stale copy and tries to check in — this must NOT
    // overwrite the blob Bob is editing, and must NOT delete Bob's lock.
    tokio::fs::write(&alice_path, b"alice's stale edit")
        .await
        .unwrap();
    let err = alice
        .checkin(&file_id)
        .await
        .expect_err("Alice's check-in must be rejected while Bob holds the lock");
    let msg = format!("{err}");
    assert!(msg.contains("Bob"), "error should name the holder: {msg}");

    // Bob's lock must still be intact: a third engine still can't check out.
    let carol = make_engine(&fix, "shared-passphrase", "Carol").await;
    carol
        .checkout(&file_id, Some(LockType::Indefinite))
        .await
        .expect_err("Bob's lock must survive Alice's rejected check-in");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_checkout_leaves_foreign_lock_alone() {
    let fix = spawn_s3().await;
    let alice = make_engine(&fix, "shared-passphrase", "Alice").await;
    let bob = make_engine(&fix, "shared-passphrase", "Bob").await;

    let workspace = tempfile::tempdir().unwrap();
    let src = workspace.path().join("doc.txt");
    tokio::fs::write(&src, b"hello world").await.unwrap();
    let file_id = alice.upload_file(&src, None).await.unwrap();

    alice
        .checkout(&file_id, Some(LockType::Indefinite))
        .await
        .unwrap();
    bob.force_unlock(&file_id, "alice is away").await.unwrap();
    bob.checkout(&file_id, Some(LockType::Indefinite))
        .await
        .unwrap();

    // Alice discards her checkout. Her local copy is cleaned up, but Bob's
    // lock must survive.
    alice
        .cancel_checkout(&file_id)
        .await
        .expect("cancel_checkout succeeds even when the lock moved on");
    let carol = make_engine(&fix, "shared-passphrase", "Carol").await;
    carol
        .checkout(&file_id, Some(LockType::Indefinite))
        .await
        .expect_err("Bob's lock must survive Alice's cancel_checkout");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_checkout_releases_lock() {
    let fix = spawn_s3().await;
    let alice = make_engine(&fix, "shared-passphrase", "Alice").await;
    let bob = make_engine(&fix, "shared-passphrase", "Bob").await;

    let workspace = tempfile::tempdir().unwrap();
    let src = workspace.path().join("doc.txt");
    tokio::fs::write(&src, b"hello world").await.unwrap();
    let file_id = alice.upload_file(&src, None).await.unwrap();

    alice
        .checkout(&file_id, Some(LockType::Indefinite))
        .await
        .unwrap();
    alice
        .cancel_checkout(&file_id)
        .await
        .expect("Alice can release her own lock");

    // Bob can now acquire it
    bob.checkout(&file_id, Some(LockType::Indefinite))
        .await
        .expect("Bob acquires after Alice releases");
}
