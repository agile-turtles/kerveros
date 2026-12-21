// SPDX-License-Identifier: GPL-3.0-or-later
//! Second audit of the sync engine (2026-12-21). Each test asserts the
//! correct behaviour, so it fails on the defect and passes once it is fixed.
//! The ids (y1, y2, …) match the audit report.
//!
//! Needs Docker (versitygw through testcontainers), like the other `sync_*`
//! suites. `y6` is a plain unit test.

mod common;

use common::{spawn_s3, S3Fixture};
use kerveros_lib::crypto;
use kerveros_lib::locks::LockType;
use kerveros_lib::s3::{BucketConfig, S3Client};
use kerveros_lib::sync::{cancel_batch, CancelHandle, SyncConfig, SyncEngine};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use testcontainers::core::ExecCommand;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const PASS: &str = "shared-passphrase";
const MANIFEST: &str = ".kerveros/manifest.enc";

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

fn raw(b: &BucketConfig) -> S3Client {
    S3Client::new(b.clone()).unwrap()
}

// A manifest lock as a 1.2.0 client writes it while it commits.
async fn plant_manifest_lock(b: &BucketConfig) {
    let v = serde_json::json!({
        "locked_by": "Carol",
        "locked_at": chrono::Utc::now().to_rfc3339(),
        "token": "carol",
    });
    raw(b)
        .put_object(
            ".kerveros/manifest.lock",
            serde_json::to_vec(&v).unwrap(),
            false,
        )
        .await
        .unwrap();
}

// Set the provider's LastModified of objects under `rel` to 2026-01-01.
async fn backdate(fix: &S3Fixture, rel: &str) {
    let path = format!("/tmp/kerveros-test/{rel}");
    let cmd = format!("find {path} -type f -exec touch -t 202601010000 {{}} +");
    let mut r = fix
        .container
        .exec(ExecCommand::new(["sh", "-c", cmd.as_str()]))
        .await
        .unwrap();
    let _ = r.stdout_to_vec().await;
}

// The manifest revision (F1) as stored: `salt` = "KVR1" | u64 big-endian | 4 bytes.
async fn revision(b: &BucketConfig) -> u64 {
    let enc = raw(b).get_object(MANIFEST).await.unwrap();
    let v: serde_json::Value =
        serde_json::from_slice(&crypto::decrypt_data(&enc, &key()).unwrap()).unwrap();
    let salt: Vec<u8> = serde_json::from_value(v["salt"].clone()).unwrap();
    if &salt[..4] != b"KVR1" {
        return 0;
    }
    u64::from_be_bytes(salt[4..12].try_into().unwrap())
}

fn is_rollback<T: std::fmt::Debug>(r: &Result<T, kerveros_lib::sync::SyncError>) -> bool {
    matches!(r, Err(e) if e.to_string().starts_with("Manifest rollback:"))
}

// ---------- fault-injecting proxy (copied from sync_safety.rs) ----------

#[derive(Clone, Copy, Debug)]
enum Act {
    Fwd,
    Delay(u64),
    /// Forward the request, then close the connection with no response:
    /// the request lands, its answer is lost.
    Drop,
    /// Answer 500 without forwarding.
    Fail,
}

type Rule = Arc<Mutex<dyn FnMut(&str, &str) -> Act + Send>>;

fn rule(f: impl FnMut(&str, &str) -> Act + Send + 'static) -> Rule {
    Arc::new(Mutex::new(f))
}

async fn proxy(upstream: &BucketConfig, rule: Rule) -> BucketConfig {
    let up = upstream.endpoint.trim_start_matches("http://").to_string();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut c, _) = l.accept().await.unwrap();
            let up = up.clone();
            let rule = rule.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut t = [0u8; 8192];
                let head_end = loop {
                    let n = c.read(&mut t).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&t[..n]);
                    if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break p;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let mut it = head.split(' ');
                let (m, p) = (
                    it.next().unwrap().to_string(),
                    it.next().unwrap().to_string(),
                );
                let act = (rule.lock().unwrap())(&m, &p);
                if let Act::Delay(ms) = act {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                if let Act::Fail = act {
                    let _ = c
                        .write_all(
                            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                    return;
                }
                let mut u = TcpStream::connect(&up).await.unwrap();
                u.write_all(&buf[..head_end]).await.unwrap();
                u.write_all(b"\r\nConnection: close").await.unwrap();
                u.write_all(&buf[head_end..]).await.unwrap();
                if let Act::Drop = act {
                    // Small requests only: the whole body is already in `buf`.
                    let mut resp = Vec::new();
                    let _ = u.read_to_end(&mut resp).await;
                    return;
                }
                let (mut ur, mut uw) = u.into_split();
                let (mut cr, mut cw) = c.into_split();
                let up_task = tokio::spawn(async move {
                    let mut t = vec![0u8; 64 * 1024];
                    loop {
                        let n = cr.read(&mut t).await.unwrap_or(0);
                        if n == 0 || uw.write_all(&t[..n]).await.is_err() {
                            break;
                        }
                    }
                });
                let _ = tokio::io::copy(&mut ur, &mut cw).await;
                let _ = cw.shutdown().await;
                up_task.abort();
            });
        }
    });
    BucketConfig {
        endpoint: format!("http://127.0.0.1:{port}"),
        ..upstream.clone()
    }
}

macro_rules! t {
    ($n:ident, $fix:ident, $b:block) => {
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn $n() {
            let $fix = spawn_s3().await;
            $b
        }
    };
}

// ---------- Y1: F1 accept stamps a revision a teammate already passed ----------

// Alice's app last saw revision r; Bob then wrote two more. An older copy
// comes back and Alice accepts it. The accepted list gets r + 1, which is
// not above Bob's revisions: a replay of Bob's newest (abandoned) list is
// then taken as current, and GC deletes a file Alice added after the accept.
t!(
    y1_accept_stays_above_every_revision_of_the_abandoned_list,
    fix,
    {
        let s3 = raw(&fix.bucket);
        let a = engine_at(&fix.bucket, "Alice", &tmp());
        let bob = engine_at(&fix.bucket, "Bob", &tmp());
        a.upload_file(&put(&tmp(), "zero.txt", b"0"), None)
            .await
            .unwrap();
        let old = s3.get_object(MANIFEST).await.unwrap();
        a.upload_file(&put(&tmp(), "one.txt", b"1"), None)
            .await
            .unwrap();
        // Bob works on; Alice's app does not refresh meanwhile.
        bob.upload_file(&put(&tmp(), "two.txt", b"2"), None)
            .await
            .unwrap();
        bob.upload_file(&put(&tmp(), "three.txt", b"3"), None)
            .await
            .unwrap();
        let newest = s3.get_object(MANIFEST).await.unwrap();

        // An older copy comes back; Alice accepts it as a deliberate restore.
        s3.put_object(MANIFEST, old, false).await.unwrap();
        assert!(is_rollback(&a.list_files().await));
        a.accept_current_manifest().await.unwrap();
        // Alice adds a file to the restored list.
        let four = a
            .upload_file(&put(&tmp(), "four.txt", b"4"), None)
            .await
            .unwrap();

        // The abandoned newer list is replayed; a day later Alice runs GC.
        s3.put_object(MANIFEST, newest, false).await.unwrap();
        let listed = a.list_files().await;
        backdate(&fix, ".kerveros/files").await;
        let gc = a.garbage_collect().await;
        assert!(
            s3.object_exists(&format!(".kerveros/files/{four}"))
                .await
                .unwrap(),
            "the replayed abandoned list was accepted (list: {:?}) and GC deleted four.txt, \
         added after the accept (gc: {gc:?})",
            listed.map(|v| v.into_iter().map(|f| f.name).collect::<Vec<_>>())
        );
        assert!(is_rollback(&a.list_files().await));
    }
);

// The same accept: Bob saw a higher revision than Alice, so the list Alice
// accepted reads as a rollback on Bob's computer. CLAUDE.md promises that
// teammates follow an accept without a banner.
t!(y1b_a_teammate_with_a_higher_mark_follows_an_accept, fix, {
    let s3 = raw(&fix.bucket);
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let bob = engine_at(&fix.bucket, "Bob", &tmp());
    a.upload_file(&put(&tmp(), "zero.txt", b"0"), None)
        .await
        .unwrap();
    let old = s3.get_object(MANIFEST).await.unwrap();
    a.upload_file(&put(&tmp(), "one.txt", b"1"), None)
        .await
        .unwrap();
    bob.upload_file(&put(&tmp(), "two.txt", b"2"), None)
        .await
        .unwrap();
    bob.upload_file(&put(&tmp(), "three.txt", b"3"), None)
        .await
        .unwrap();
    let bob_saw = revision(&fix.bucket).await;
    s3.put_object(MANIFEST, old, false).await.unwrap();
    assert!(is_rollback(&a.list_files().await));
    a.accept_current_manifest().await.unwrap();
    let accepted = revision(&fix.bucket).await;
    let r = bob.list_files().await;
    assert!(
        r.is_ok(),
        "Bob (saw revision {bob_saw}) refuses the list Alice accepted at revision {accepted}: {:?}",
        r.err()
    );
});

// ---------- Y2: a large batch can never be committed ----------

// The pre-commit blob check runs under the manifest lock and must end
// within 15 s (`lock_is_fresh`), 32 HEADs at a time. 1,000 files at
// 600 ms per HEAD need about 19 s, so the commit always fails, and a retry
// fails the same way. (At 150 ms per HEAD the limit is about 3,200 files.)
t!(y2_a_large_batch_commits, fix, {
    let pa = proxy(
        &fix.bucket,
        rule(|m, p| {
            if m == "HEAD" && p.contains("/files/") {
                Act::Delay(600)
            } else {
                Act::Fwd
            }
        }),
    )
    .await;
    let a = engine_at(&pa, "Alice", &tmp());
    let d = tmp();
    let paths: Vec<PathBuf> = (0..1000)
        .map(|i| {
            put(
                &d,
                &format!("scan{i:04}.txt"),
                format!("page {i}").as_bytes(),
            )
        })
        .collect();
    let added = a.upload_files_batch(paths, None, None).await;
    let added = added.unwrap_or_else(|e| panic!("batch of 1,000 files failed: {e}"));
    assert_eq!(added.len(), 1000);
});

// Y2 (chunks): a chunk that fails leaves the earlier chunks added and adds
// nothing of its own or of later chunks; the batch reports the failure.
// The first chunk's 128 blob checks are quick; every later check takes 6 s,
// so the second chunk's check outlives the 15 s lock freshness.
t!(y2b_a_failed_chunk_keeps_the_earlier_chunks, fix, {
    let mut heads = 0;
    let pa = proxy(
        &fix.bucket,
        rule(move |m, p| {
            if m == "HEAD" && p.contains("/files/") {
                heads += 1;
                if heads > 128 {
                    return Act::Delay(6000);
                }
            }
            Act::Fwd
        }),
    )
    .await;
    let a = engine_at(&pa, "Alice", &tmp());
    let d = tmp();
    let paths: Vec<PathBuf> = (0..200)
        .map(|i| put(&d, &format!("p{i:03}.txt"), format!("page {i}").as_bytes()))
        .collect();
    let r = a.upload_files_batch(paths, None, None).await;
    assert!(r.is_err(), "the second chunk cannot pass its check: {r:?}");
    let listed = engine_at(&fix.bucket, "Bob", &tmp())
        .list_files()
        .await
        .unwrap();
    assert_eq!(listed.len(), 128, "exactly the first chunk is added");
});

// ---------- Y3: Cancel while the dialog says "Preparing…" is lost ----------

// The batch registers its cancel flag only after the folder walk and the
// manifest fetch. The dialog shows "Cancel batch" from the start, so a
// click in that time hits no flag (or the previous batch's) and the whole
// batch uploads.
t!(y3_cancel_while_preparing_stops_the_batch, fix, {
    engine_at(&fix.bucket, "Bob", &tmp())
        .upload_file(&put(&tmp(), "seed.txt", b"seed"), None)
        .await
        .unwrap();
    let pa = proxy(
        &fix.bucket,
        rule(|m, p| {
            if m == "GET" && p.contains("manifest.enc") {
                Act::Delay(2000)
            } else {
                Act::Fwd
            }
        }),
    )
    .await;
    let handle: CancelHandle = Arc::new(Mutex::new(None));
    let a = Arc::new(engine_at(&pa, "Alice", &tmp()).with_cancel_handle(handle.clone()));
    let d = tmp();
    let paths: Vec<PathBuf> = (0..20)
        .map(|i| put(&d, &format!("f{i}.txt"), format!("body {i}").as_bytes()))
        .collect();
    let a2 = a.clone();
    let h = tokio::spawn(async move { a2.upload_files_batch(paths, None, None).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    cancel_batch(&handle); // the user clicks "Cancel batch" on "Preparing…"
    let added = h.await.unwrap().unwrap();
    assert!(
        added.is_empty(),
        "Cancel was ignored: {} of 20 files uploaded",
        added.len()
    );
});

// ---------- Y4: a root file and a folder with the same name ----------

// A root file "Reports" and a folder "Reports" both map to `<ws>/Reports`.
// With the file checked out, no file of the folder can be checked out:
// `create_private_dir` fails on the existing file. (Backup handles the same
// collision since A14; checkout does not. On macOS and Windows "reports"
// and "Reports" collide too.)
t!(y4_a_root_file_and_a_folder_with_one_name_both_open, fix, {
    let ws = tmp();
    let a = engine_at(&fix.bucket, "Alice", &ws);
    let f = a
        .upload_file(&put(&tmp(), "Reports", b"root file"), None)
        .await
        .unwrap();
    let g = a
        .upload_file(&put(&tmp(), "q1.txt", b"q1"), Some("Reports"))
        .await
        .unwrap();
    let pf = a.checkout(&f, None).await.unwrap().path;
    let pg = a.checkout(&g, None).await;
    let pg = pg.unwrap_or_else(|e| panic!("checkout of Reports/q1.txt failed: {e}"));
    assert_eq!(std::fs::read(&pg.path).unwrap(), b"q1");
    assert_eq!(std::fs::read(&pf).unwrap(), b"root file");
});

// ---------- Y5: a second backup into the same folder ----------

// `backup_all` promises never to overwrite a file, and the A14 fix says
// "create_new". The metadata is written with `atomic_write` (rename), so a
// second backup into the same folder replaces the first backup's
// `_kerveros/manifest.json` and its history files.
t!(y5_a_second_backup_keeps_the_first_backups_metadata, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    a.upload_file(&put(&tmp(), "one.txt", b"1"), None)
        .await
        .unwrap();
    let d = tmp();
    a.backup_all(&d).await.unwrap();
    let first = std::fs::read(d.join("_kerveros").join("manifest.json")).unwrap();
    a.upload_file(&put(&tmp(), "two.txt", b"2"), None)
        .await
        .unwrap();
    a.backup_all(&d).await.unwrap();
    assert_eq!(
        std::fs::read(d.join("_kerveros").join("manifest.json")).unwrap(),
        first,
        "the second backup replaced the first backup's _kerveros/manifest.json"
    );
});

// ---------- Y6: Windows device names with superscript digits ----------

// Microsoft's naming rules reserve COM¹, COM², COM³, LPT¹, LPT² and LPT³
// (with any extension): "echo test > COM¹ fails to create a file". A Mac
// or Linux user can upload such a name, and a Windows teammate can never
// check it out (A13's class: names that upload but never open).
#[test]
fn y6_windows_superscript_device_names_are_refused_at_upload() {
    for n in [
        "COM¹.txt",
        "com².pdf",
        "COM³",
        "LPT¹.doc",
        "lpt².txt",
        "LPT³",
    ] {
        assert!(
            kerveros_lib::local::validate_upload_name(n).is_err(),
            "{n} is a reserved device name on Windows"
        );
    }
}

// ---------- Y7: mixed team: a 1.2.0 save reverts a check-in onto a deleted blob ----------

// Carol (1.2.0) uploads a file: she takes manifest.lock, reads the list,
// and uploads the blob inside the lock (1.2.0 `upload_file`), which on a
// slow or flaky link takes over 30 s. Alice (2.0) checks in meanwhile: she
// takes the lock over as stale, switches the entry to a new id and deletes
// the old blob at once. Carol then saves the list she read, unconditionally
// (1.2.0 `save_manifest`). The file's entry is back on the deleted blob:
// nobody can open it, and Alice's version is an unreferenced blob that GC
// removes. Before F2 the same revert left a readable blob behind.
t!(
    y7_a_1_2_0_save_never_leaves_an_entry_without_its_blob,
    fix,
    {
        let s3 = raw(&fix.bucket);
        let a = engine_at(&fix.bucket, "Alice", &tmp());
        let id = a
            .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
            .await
            .unwrap();
        let p = a.checkout(&id, None).await.unwrap().path;
        std::fs::write(&p, b"alice v2").unwrap();

        // Carol (1.2.0) starts an upload: lock, read the list, slow blob upload.
        plant_manifest_lock(&fix.bucket).await;
        let carol_read = s3.get_object(MANIFEST).await.unwrap();
        // Over 30 s later by the provider's clock, her upload still runs.
        backdate(&fix, ".kerveros/manifest.lock").await;

        let v2 = a.checkin(&id).await.unwrap();
        assert_ne!(v2, id);

        // Carol's upload ends; 1.2.0 saves the list it read, plus its entry.
        let mut v: serde_json::Value =
            serde_json::from_slice(&crypto::decrypt_data(&carol_read, &key()).unwrap()).unwrap();
        let carol_blob = crypto::encrypt_file(b"carol", &key()).unwrap();
        s3.put_object(".kerveros/files/ca201ca201ca", carol_blob, false)
            .await
            .unwrap();
        let mut entry = v["files"][&id].clone();
        entry["name"] = "carol.txt".into();
        entry["checksum_sha256"] =
            hex::encode(<sha2::Sha256 as sha2::Digest>::digest(b"carol")).into();
        v["files"]["ca201ca201ca"] = entry;
        let enc = crypto::encrypt_data(&serde_json::to_vec(&v).unwrap(), &key()).unwrap();
        s3.put_object(MANIFEST, enc, false).await.unwrap();
        let _ = s3.delete_object(".kerveros/manifest.lock").await;

        // Every file the team's list shows must open.
        let bob = engine_at(&fix.bucket, "Bob", &tmp());
        for f in bob.list_files().await.unwrap() {
            if let Err(e) = bob.download_copy(&f.file_id).await {
                panic!("{} ({}) cannot be opened: {e}", f.name, f.file_id);
            }
        }
    }
);

async fn file_opens_for_everyone(b: &BucketConfig) {
    let bob = engine_at(b, "Bob", &tmp());
    for f in bob.list_files().await.unwrap() {
        if let Err(e) = bob.download_copy(&f.file_id).await {
            panic!("{} ({}) cannot be opened: {e}", f.name, f.file_id);
        }
    }
}

// Y7 (later call): Alice takes over Carol's stale 1.2.0 lock in one call and
// releases it. Her next check-in gets a fresh lock, so the per-call flag
// does not stop it from deleting the old blob, and Carol's late save of the
// list she read points the file back at that blob.
t!(
    y7b_after_a_1_2_0_takeover_no_later_call_deletes_a_blob,
    fix,
    {
        let s3 = raw(&fix.bucket);
        let a = engine_at(&fix.bucket, "Alice", &tmp());
        let id = a
            .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
            .await
            .unwrap();
        let p = a.checkout(&id, None).await.unwrap().path;
        std::fs::write(&p, b"alice v2").unwrap();

        plant_manifest_lock(&fix.bucket).await;
        let carol_read = s3.get_object(MANIFEST).await.unwrap();
        backdate(&fix, ".kerveros/manifest.lock").await;

        // Alice uploads another file: she takes over Carol's lock and releases it.
        a.upload_file(&put(&tmp(), "three.txt", b"3"), None)
            .await
            .unwrap();
        // Her check-in takes a fresh lock.
        assert_ne!(a.checkin(&id).await.unwrap(), id);

        // Carol's upload ends; 1.2.0 saves the list it read.
        s3.put_object(MANIFEST, carol_read, false).await.unwrap();
        file_opens_for_everyone(&fix.bucket).await;
    }
);

// Y7 (lost answer): the takeover PUT lands but its response is lost. The
// next pass finds its own lock and must still count it as a takeover.
t!(y7c_a_takeover_whose_answer_is_lost_still_counts, fix, {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let s3 = raw(&fix.bucket);
    // 0 = not armed; from 1 on, counts the lock PUTs after Carol's lock.
    let lock_puts = Arc::new(AtomicUsize::new(0));
    let seen = lock_puts.clone();
    let pa = proxy(
        &fix.bucket,
        rule(move |m, p| {
            if m == "PUT" && p.contains("manifest.lock") && seen.load(SeqCst) > 0 {
                // 1: If-None-Match (412 on Carol's lock), 2: the takeover.
                if seen.fetch_add(1, SeqCst) == 2 {
                    return Act::Drop;
                }
            }
            Act::Fwd
        }),
    )
    .await;
    let a = engine_at(&pa, "Alice", &tmp());
    let id = a
        .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
        .await
        .unwrap();
    let p = a.checkout(&id, None).await.unwrap().path;
    std::fs::write(&p, b"alice v2").unwrap();
    plant_manifest_lock(&fix.bucket).await;
    let carol_read = s3.get_object(MANIFEST).await.unwrap();
    backdate(&fix, ".kerveros/manifest.lock").await;
    lock_puts.store(1, SeqCst);
    assert_ne!(a.checkin(&id).await.unwrap(), id);
    assert!(lock_puts.load(SeqCst) > 2, "the takeover PUT never ran");
    s3.put_object(MANIFEST, carol_read, false).await.unwrap();
    file_opens_for_everyone(&fix.bucket).await;
});

// Y7 (lock age): 1.2.0 judges `manifest.lock` stale by its `locked_at`, by
// its own clock. A 2.0 lock that waited 20 s for a teammate must not carry
// the time the wait began, or 1.2.0 takes it over 10 s after it was won.
t!(y7d_a_won_manifest_lock_carries_the_time_it_was_won, fix, {
    let s3 = raw(&fix.bucket);
    // A slow list write keeps Alice's lock in place long enough to read it.
    let pa = proxy(
        &fix.bucket,
        rule(|m, p| {
            if m == "PUT" && p.contains("manifest.enc") {
                Act::Delay(1500)
            } else {
                Act::Fwd
            }
        }),
    )
    .await;
    let a = Arc::new(engine_at(&pa, "Alice", &tmp()));
    a.upload_file(&put(&tmp(), "one.txt", b"1"), None)
        .await
        .unwrap();
    plant_manifest_lock(&fix.bucket).await;
    let a2 = a.clone();
    let h = tokio::spawn(async move { a2.upload_file(&put(&tmp(), "two.txt", b"2"), None).await });
    tokio::time::sleep(Duration::from_secs(6)).await;
    s3.delete_object(".kerveros/manifest.lock").await.unwrap();
    // Read Alice's lock while she holds it.
    let mut body = None;
    for _ in 0..200 {
        if let Ok(b) = s3.get_object(".kerveros/manifest.lock").await {
            body = Some((b, chrono::Utc::now()));
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    h.await.unwrap().unwrap();
    let (body, read_at) = body.expect("no lock seen");
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let at = chrono::DateTime::parse_from_rfc3339(v["locked_at"].as_str().unwrap()).unwrap();
    let age = read_at - at.with_timezone(&chrono::Utc);
    assert!(
        age < chrono::Duration::seconds(3),
        "the lock says it was taken {}s ago",
        age.num_seconds()
    );
});

// ---------- Y8: two connects at once spoil the conditional-write probe ----------

// `test_connection` writes, probes and deletes one shared key,
// `.kerveros/.connection-test`. When a teammate connects at the same moment
// and deletes it between Alice's first write and her `If-None-Match` probe,
// the probe lands and Alice's client concludes that the provider ignores
// conditional writes: for the whole session her file locks fall back to the
// racy HEAD emulation and the UI shows a false warning.
t!(
    y8_concurrent_connects_still_detect_conditional_writes,
    fix,
    {
        let mut n = 0;
        let pa = proxy(
            &fix.bucket,
            rule(move |m, p| {
                if m == "PUT" && p.contains(".connection-test") {
                    n += 1;
                    if n == 2 {
                        return Act::Delay(1500); // Alice's If-None-Match probe
                    }
                }
                Act::Fwd
            }),
        )
        .await;
        let alice = raw(&pa);
        let bob = raw(&fix.bucket);
        let h = tokio::spawn(async move { alice.test_connection().await });
        tokio::time::sleep(Duration::from_millis(500)).await;
        bob.test_connection().await.unwrap(); // Bob connects at the same moment
        let caps = h.await.unwrap().unwrap();
        assert!(
            caps.if_none_match && caps.if_match,
            "versitygw enforces both conditions, but Alice's probe found {caps:?}"
        );
    }
);

// ---------- Y9: check-in deletes edits saved while it uploads ----------

// Check-in reads the local file, uploads it (minutes for a large file on a
// slow uplink), commits, and then deletes the local file (A17). The editor
// is often still open, and an explicit save or an autosave during the upload
// writes newer edits to that file. The delete removes them: they are in
// neither the bucket nor on disk.
t!(y9_edits_saved_during_a_checkin_upload_are_kept, fix, {
    let pa = proxy(
        &fix.bucket,
        rule(|m, p| {
            if m == "PUT" && p.contains("/files/") {
                Act::Delay(2000)
            } else {
                Act::Fwd
            }
        }),
    )
    .await;
    let a = Arc::new(engine_at(&pa, "Alice", &tmp()));
    let id = a
        .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
        .await
        .unwrap();
    let p = a.checkout(&id, None).await.unwrap().path;
    std::fs::write(&p, b"v2").unwrap();
    let (a2, id2) = (a.clone(), id.clone());
    let h = tokio::spawn(async move { a2.checkin(&id2).await });
    tokio::time::sleep(Duration::from_millis(800)).await;
    // The upload runs; the user saves more work in the open editor.
    let later: &[u8] = b"v2 and a paragraph typed during the upload";
    std::fs::write(&p, later).unwrap();
    let new_id = h.await.unwrap().unwrap();
    let enc = raw(&fix.bucket)
        .get_object(&format!(".kerveros/files/{new_id}"))
        .await
        .unwrap();
    let in_bucket = crypto::decrypt_file(&enc, &key()).unwrap();
    let on_disk = std::fs::read(&p).ok();
    assert!(
        in_bucket == later || on_disk.as_deref() == Some(later),
        "the edits saved during the upload are lost: bucket has {:?}, local file {:?}",
        String::from_utf8_lossy(&in_bucket),
        on_disk.map(|d| String::from_utf8_lossy(&d).into_owned())
    );
    // The app refreshes before the user chooses Edit.
    a.list_files().await.unwrap();
    a.check_modified_files(std::slice::from_ref(&new_id))
        .await
        .unwrap();
    a.cleanup_stale_locks(30, 24).await.unwrap();
    // Edit on the new version continues the kept file: same path, the later
    // edits intact, nothing reported as an older copy.
    let again = a.checkout(&new_id, None).await.unwrap();
    assert_eq!(again.path, p);
    assert!(again.kept_copy.is_none());
    assert_eq!(std::fs::read(&p).unwrap(), later);
    // ... and saving it uploads the later edits.
    let v3 = a.checkin(&new_id).await.unwrap();
    let enc = raw(&fix.bucket)
        .get_object(&format!(".kerveros/files/{v3}"))
        .await
        .unwrap();
    assert_eq!(crypto::decrypt_file(&enc, &key()).unwrap(), later);
});

// Y9 (report): the check-in tells which local copy it kept.
t!(y9b_checkin_reports_the_kept_copy, fix, {
    let pa = proxy(
        &fix.bucket,
        rule(|m, p| {
            if m == "PUT" && p.contains("/files/") {
                Act::Delay(1500)
            } else {
                Act::Fwd
            }
        }),
    )
    .await;
    let a = Arc::new(engine_at(&pa, "Alice", &tmp()));
    let id = a
        .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
        .await
        .unwrap();
    let p = a.checkout(&id, None).await.unwrap().path;
    std::fs::write(&p, b"v2").unwrap();
    let (a2, id2) = (a.clone(), id.clone());
    let h = tokio::spawn(async move { a2.checkin_detailed(&id2).await });
    tokio::time::sleep(Duration::from_millis(600)).await;
    std::fs::write(&p, b"v2 plus more").unwrap();
    let r = h.await.unwrap().unwrap();
    assert_eq!(r.kept_edits.as_deref(), Some(p.as_path()));
    // Without a later save, nothing is kept and the local copy goes.
    let q = a.checkout(&r.file_id, None).await.unwrap().path;
    std::fs::write(&q, b"v3").unwrap();
    let r2 = a.checkin_detailed(&r.file_id).await.unwrap();
    assert!(r2.kept_edits.is_none());
    assert!(!q.exists());
});

// Y9 (no changes): Save & Release on an unchanged file only releases the
// lock, then deletes the local copy. An editor save that lands meanwhile
// (an autosave on focus loss) must not be deleted.
t!(y9c_a_save_during_an_unchanged_checkin_is_kept, fix, {
    let pa = proxy(
        &fix.bucket,
        rule(|m, p| {
            if m == "DELETE" && p.contains("/locks/") {
                Act::Delay(1500)
            } else {
                Act::Fwd
            }
        }),
    )
    .await;
    let a = Arc::new(engine_at(&pa, "Alice", &tmp()));
    let id = a
        .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
        .await
        .unwrap();
    let p = a.checkout(&id, None).await.unwrap().path;
    let (a2, id2) = (a.clone(), id.clone());
    let h = tokio::spawn(async move { a2.checkin_detailed(&id2).await });
    tokio::time::sleep(Duration::from_millis(600)).await;
    let later: &[u8] = b"v1 and a late autosave";
    std::fs::write(&p, later).unwrap();
    let r = h.await.unwrap().unwrap();
    assert_eq!(
        std::fs::read(&p).ok().as_deref(),
        Some(later),
        "the late save is gone"
    );
    assert_eq!(r.kept_edits.as_deref(), Some(p.as_path()));
    // The app refreshes before the user chooses Edit.
    a.list_files().await.unwrap();
    a.check_modified_files(std::slice::from_ref(&id))
        .await
        .unwrap();
    a.cleanup_stale_locks(30, 24).await.unwrap();
    // Edit continues the kept file, and saving uploads it.
    let again = a.checkout(&id, None).await.unwrap();
    assert_eq!(again.path, p);
    assert!(again.kept_copy.is_none());
    assert_eq!(std::fs::read(&p).unwrap(), later);
    let v2 = a.checkin(&id).await.unwrap();
    let enc = raw(&fix.bucket)
        .get_object(&format!(".kerveros/files/{v2}"))
        .await
        .unwrap();
    assert_eq!(crypto::decrypt_file(&enc, &key()).unwrap(), later);
});

// ---------- Y10: re-uploading a file whose blob is gone repairs nothing ----------

// A12's fix is "always write or verify the blob". `upload_file` (and the
// batch) still return the existing id as a "resumed upload" when the list
// has the same content under the same name, without writing or checking the
// blob. When the blob is gone (the y7 revert, or bucket damage), the obvious
// repair, uploading the same file again, reports success and the file stays
// unreadable.
t!(y10_reupload_restores_a_missing_blob, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let src = put(&tmp(), "contract.pdf", b"signed contract");
    let id = a.upload_file(&src, None).await.unwrap();
    raw(&fix.bucket)
        .delete_object(&format!(".kerveros/files/{id}"))
        .await
        .unwrap();
    assert!(a.download_copy(&id).await.is_err());
    let again = a.upload_file(&src, None).await.unwrap();
    assert_eq!(again, id);
    let r = a.download_copy(&id).await;
    assert!(
        r.is_ok(),
        "the upload reported success, but the file still cannot be opened: {:?}",
        r.err()
    );
});

// ---------- Y8b: the clock probe shares one key too ----------

// `server_now` writes `.kerveros/.clock-probe`, HEADs it and deletes it. A
// teammate's call in between deletes the object before Alice's HEAD, so
// Alice gets no time. GC then fails (sync.rs `garbage_collect_locked`), and
// `manifest_lock_is_stale` reads the error as "not stale", so a crashed
// client's manifest.lock is not taken over in that attempt.
t!(y8b_concurrent_clock_probes_both_get_the_time, fix, {
    let pa = proxy(
        &fix.bucket,
        rule(|m, p| {
            if m == "HEAD" && p.contains(".clock-probe") {
                Act::Delay(1500)
            } else {
                Act::Fwd
            }
        }),
    )
    .await;
    let alice = raw(&pa);
    let bob = raw(&fix.bucket);
    let h = tokio::spawn(async move { alice.server_now().await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    bob.server_now().await.unwrap();
    let r = h.await.unwrap();
    assert!(r.is_ok(), "Alice's clock probe failed: {:?}", r.err());
});

async fn expire_lock(b: &BucketConfig, id: &str) {
    let s3 = raw(b);
    let k = format!(".kerveros/locks/{id}.lock");
    let mut l = kerveros_lib::locks::LockFile::from_json(
        &String::from_utf8(s3.get_object(&k).await.unwrap()).unwrap(),
    )
    .unwrap();
    l.locked_at -= chrono::Duration::hours(3);
    l.expires_at = l.expires_at.map(|e| e - chrono::Duration::hours(3));
    s3.put_object(&k, l.to_json().unwrap().into_bytes(), false)
        .await
        .unwrap();
}

// ---------- Y11: check-in on an expired own lock races a takeover ----------

// `checkin` reads the lock once, before the upload (sync.rs:1865). An own
// expired lock passes (1873) and is not renewed, and the commit closure
// checks only the checksum. Bob takes the expired lock during Alice's
// upload and checks out v1; Alice's commit then switches the file to a new
// id. Both calls succeed: Bob holds a lock on a dead id and edits a version
// that is already replaced, while the new id shows Available to everyone.
// A2's fix says the lock is checked under the manifest lock.
t!(
    y11_checkin_and_a_takeover_of_its_lock_never_both_succeed,
    fix,
    {
        let pa = proxy(
            &fix.bucket,
            rule(|m, p| {
                if m == "PUT" && p.contains("/files/") {
                    Act::Delay(2000)
                } else {
                    Act::Fwd
                }
            }),
        )
        .await;
        let a = Arc::new(engine_at(&pa, "Alice", &tmp()));
        let bob = engine_at(&fix.bucket, "Bob", &tmp());
        let id = a
            .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
            .await
            .unwrap();
        let p = a.checkout(&id, None).await.unwrap().path;
        std::fs::write(&p, b"alice v2").unwrap();
        expire_lock(&fix.bucket, &id).await;
        let (a2, id2) = (a.clone(), id.clone());
        let h = tokio::spawn(async move { a2.checkin(&id2).await });
        tokio::time::sleep(Duration::from_millis(800)).await;
        let b = bob.checkout(&id, None).await;
        let c = h.await.unwrap();
        let listed: Vec<String> = bob
            .list_files()
            .await
            .unwrap()
            .into_iter()
            .map(|f| format!("{} {} {:?}", f.file_id, f.name, f.status))
            .collect();
        assert!(
            !(b.is_ok() && c.is_ok()),
            "Bob checked out {id} and Alice's check-in moved the file to {:?}; list: {listed:?}",
            c.ok()
        );
    }
);

// ---------- Y12: delete races a checkout ----------

// `delete_file` reads the lock once (sync.rs:2111), then waits for
// manifest.lock, removes the entry, and deletes whatever lock exists
// (2137, unconditional). A checkout in that gap succeeds, and the delete
// then removes the file and the new holder's lock.
t!(y12_delete_and_a_checkout_never_both_succeed, fix, {
    let pa = proxy(
        &fix.bucket,
        rule(|m, p| {
            if m == "PUT" && p.contains("manifest.lock") {
                Act::Delay(2000)
            } else {
                Act::Fwd
            }
        }),
    )
    .await;
    let a = Arc::new(engine_at(&pa, "Alice", &tmp()));
    let bob = engine_at(&fix.bucket, "Bob", &tmp());
    let id = bob
        .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
        .await
        .unwrap();
    let (a2, id2) = (a.clone(), id.clone());
    let h = tokio::spawn(async move { a2.delete_file(&id2).await });
    tokio::time::sleep(Duration::from_millis(800)).await;
    let b = bob.checkout(&id, None).await;
    let d = h.await.unwrap();
    let lock_left = raw(&fix.bucket)
        .object_exists(&format!(".kerveros/locks/{id}.lock"))
        .await
        .unwrap();
    assert!(
        !(b.is_ok() && d.is_ok()),
        "Bob's checkout and Alice's delete both succeeded; Bob's lock left: {lock_left}"
    );
});

// Y12 (own lock): a failed delete must leave the user's own live lock as it
// was. It replaced an Indefinite lock with a Timed one, which a teammate
// can take over after the TTL.
t!(y12b_a_failed_delete_keeps_the_own_lock_unchanged, fix, {
    let pa = proxy(
        &fix.bucket,
        rule(|m, p| {
            if m == "PUT" && p.contains("manifest.enc") {
                Act::Fail
            } else {
                Act::Fwd
            }
        }),
    )
    .await;
    let cfg = SyncConfig {
        display_name: "Alice".into(),
        owner_id: uuid::Uuid::new_v4().to_string(),
        default_lock_type: LockType::Timed,
        default_ttl_hours: 2,
        local_cache_dir: tmp(),
        state_dir: tmp(),
    };
    let alice = SyncEngine::new(
        S3Client::new(fix.bucket.clone()).unwrap(),
        key(),
        cfg.clone(),
    );
    let id = alice
        .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
        .await
        .unwrap();
    alice
        .checkout(&id, Some(LockType::Indefinite))
        .await
        .unwrap();
    // The same person on a connection where the list cannot be written.
    let a = SyncEngine::new(S3Client::new(pa.clone()).unwrap(), key(), cfg);
    assert!(a.delete_file(&id).await.is_err());
    let l = kerveros_lib::locks::LockFile::from_json(
        &String::from_utf8(
            raw(&fix.bucket)
                .get_object(&format!(".kerveros/locks/{id}.lock"))
                .await
                .unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        l.lock_type,
        LockType::Indefinite,
        "the delete changed the lock: {l:?}"
    );
    assert!(l.expires_at.is_none());
});

// Y12 (expiring own lock): the own lock is live when delete starts, then
// expires while delete waits for the manifest lock, and Bob takes it over.
// The delete must not then remove the file Bob just checked out.
t!(y12c_delete_rechecks_the_lock_after_the_wait, fix, {
    let s3 = raw(&fix.bucket);
    let a = Arc::new(engine_at(&fix.bucket, "Alice", &tmp()));
    let bob = engine_at(&fix.bucket, "Bob", &tmp());
    let id = a
        .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
        .await
        .unwrap();
    a.checkout(&id, None).await.unwrap();
    // Alice's lock has two seconds left (`is_expired` adds 5 min of grace).
    let k = format!(".kerveros/locks/{id}.lock");
    let mut l = kerveros_lib::locks::LockFile::from_json(
        &String::from_utf8(s3.get_object(&k).await.unwrap()).unwrap(),
    )
    .unwrap();
    l.expires_at =
        Some(chrono::Utc::now() - chrono::Duration::minutes(5) + chrono::Duration::seconds(2));
    s3.put_object(&k, l.to_json().unwrap().into_bytes(), false)
        .await
        .unwrap();
    // Carol (1.2.0) holds the manifest lock, so Alice's delete waits.
    plant_manifest_lock(&fix.bucket).await;
    let (a2, id2) = (a.clone(), id.clone());
    let h = tokio::spawn(async move { a2.delete_file(&id2).await });
    tokio::time::sleep(Duration::from_secs(3)).await;
    let b = bob.checkout(&id, None).await;
    s3.delete_object(".kerveros/manifest.lock").await.unwrap();
    let d = h.await.unwrap();
    assert!(
        !(b.is_ok() && d.is_ok()),
        "Bob checked the file out and Alice's delete removed it"
    );
});

// Y1 (two offline accepts): Bob accepts one restore and writes on; Alice,
// who never saw Bob's lists, accepts a second restore. Her accept must sit
// above every list Bob wrote, or a replay of Bob's newest list passes.
t!(
    y1c_two_accepts_on_two_computers_never_share_an_epoch,
    fix,
    {
        let s3 = raw(&fix.bucket);
        let a = engine_at(&fix.bucket, "Alice", &tmp());
        let bob = engine_at(&fix.bucket, "Bob", &tmp());
        a.upload_file(&put(&tmp(), "one.txt", b"1"), None)
            .await
            .unwrap();
        let old = s3.get_object(MANIFEST).await.unwrap();
        a.upload_file(&put(&tmp(), "two.txt", b"2"), None)
            .await
            .unwrap();
        assert_eq!(bob.list_files().await.unwrap().len(), 2);

        // Restore 1: Bob accepts and writes two more files. Alice is offline.
        s3.put_object(MANIFEST, old.clone(), false).await.unwrap();
        assert!(is_rollback(&bob.list_files().await));
        bob.accept_current_manifest().await.unwrap();
        for n in ["three", "four"] {
            bob.upload_file(&put(&tmp(), &format!("{n}.txt"), n.as_bytes()), None)
                .await
                .unwrap();
        }
        let bobs_newest = s3.get_object(MANIFEST).await.unwrap();

        // Restore 2, a moment later: Alice comes back and accepts it.
        tokio::time::sleep(Duration::from_millis(1100)).await;
        s3.put_object(MANIFEST, old, false).await.unwrap();
        assert!(is_rollback(&a.list_files().await));
        a.accept_current_manifest().await.unwrap();
        assert_eq!(a.list_files().await.unwrap().len(), 1);

        // A replay of Bob's newest list is older than Alice's accept.
        s3.put_object(MANIFEST, bobs_newest, false).await.unwrap();
        assert!(
            is_rollback(&a.list_files().await),
            "Alice took Bob's abandoned list as current"
        );
    }
);

// Y13: the rollback mark lived in the workspace folder. A new folder in
// Settings (or a folder that a sync tool such as iCloud Drive or Dropbox
// rolls back) dropped it, and a replayed older list passed. The mark now
// lives in this computer's own state folder (`~/.kerveros` in the app).
t!(
    y13_the_rollback_mark_survives_a_new_workspace_folder,
    fix,
    {
        let s3 = raw(&fix.bucket);
        let state = tmp();
        let at = |ws: PathBuf| {
            SyncEngine::new(
                S3Client::new(fix.bucket.clone()).unwrap(),
                key(),
                SyncConfig {
                    display_name: "Alice".into(),
                    owner_id: "alice-install".into(),
                    default_lock_type: LockType::Timed,
                    default_ttl_hours: 2,
                    local_cache_dir: ws,
                    state_dir: state.clone(),
                },
            )
        };
        let a = at(tmp());
        a.upload_file(&put(&tmp(), "one.txt", b"1"), None)
            .await
            .unwrap();
        let old = s3.get_object(MANIFEST).await.unwrap();
        a.upload_file(&put(&tmp(), "two.txt", b"2"), None)
            .await
            .unwrap();
        // Alice picks another workspace folder; the bucket gets the old list.
        let moved = at(tmp());
        s3.put_object(MANIFEST, old, false).await.unwrap();
        assert!(
            is_rollback(&moved.list_files().await),
            "the replay passed after a new workspace folder"
        );
    }
);
