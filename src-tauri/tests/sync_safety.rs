// SPDX-License-Identifier: GPL-3.0-or-later
//! Regression tests for the data-safety defects of the 2026-12-20 audit
//! (group A, and F1 rollback protection). Each test reproduces the audit's
//! scenario and asserts the correct behaviour. The test names keep the
//! audit's numbers.
//!
//! Needs Docker (versitygw through testcontainers), like the other `sync_*`
//! suites.

mod common;

use common::{spawn_s3, S3Fixture};
use kerveros_lib::crypto;
use kerveros_lib::locks::{LockAction, LockFile, LockType};
use kerveros_lib::s3::{BucketConfig, S3Client};
use kerveros_lib::sync::{cancel_batch, CancelHandle, FileStatus, SyncConfig, SyncEngine};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use testcontainers::core::ExecCommand;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const PASS: &str = "shared-passphrase";

/// The workspace key, derived once: Argon2id takes seconds in a debug build.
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

async fn edit_manifest(b: &BucketConfig, f: impl FnOnce(&mut serde_json::Value)) {
    let s3 = raw(b);
    let enc = s3.get_object(".kerveros/manifest.enc").await.unwrap();
    let mut v: serde_json::Value =
        serde_json::from_slice(&crypto::decrypt_data(&enc, &key()).unwrap()).unwrap();
    f(&mut v);
    let enc = crypto::encrypt_data(&serde_json::to_vec(&v).unwrap(), &key()).unwrap();
    s3.put_object(".kerveros/manifest.enc", enc, false)
        .await
        .unwrap();
}

async fn blob(b: &BucketConfig, id: &str) -> Vec<u8> {
    let enc = raw(b)
        .get_object(&format!(".kerveros/files/{id}"))
        .await
        .unwrap();
    crypto::decrypt_file(&enc, &key()).unwrap()
}

/// The id of the listed file `folder`/`name`.
async fn id_of(e: &SyncEngine, folder: &str, name: &str) -> String {
    e.list_files()
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.name == name && f.folder == folder)
        .unwrap_or_else(|| panic!("{folder}/{name} is listed"))
        .file_id
}

/// The bucket content of the listed file `folder`/`name`.
async fn content(e: &SyncEngine, b: &BucketConfig, folder: &str, name: &str) -> Vec<u8> {
    blob(b, &id_of(e, folder, name).await).await
}

async fn expire_lock(b: &BucketConfig, id: &str) {
    let s3 = raw(b);
    let k = format!(".kerveros/locks/{id}.lock");
    let mut l =
        LockFile::from_json(&String::from_utf8(s3.get_object(&k).await.unwrap()).unwrap()).unwrap();
    l.locked_at -= chrono::Duration::hours(3);
    l.expires_at = l.expires_at.map(|e| e - chrono::Duration::hours(3));
    s3.put_object(&k, l.to_json().unwrap().into_bytes(), false)
        .await
        .unwrap();
}

/// A manifest lock as a crashed or busy teammate leaves it.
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

/// Set the provider's LastModified of objects under `rel` (a path below the
/// bucket) to 2026-01-01. versitygw's POSIX backend reports file mtimes.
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

// ---------- fault-injecting proxy ----------

#[derive(Clone, Copy, Debug)]
enum Act {
    Fwd,
    Delay(u64),
    Status(u16),
    DropResponse,
    Throttle(usize),
}

type Rule = Arc<Mutex<dyn FnMut(&str, &str) -> Act + Send>>;

fn rule(f: impl FnMut(&str, &str) -> Act + Send + 'static) -> Rule {
    Arc::new(Mutex::new(f))
}

/// A TCP proxy in front of the fixture that delays, fails, throttles or drops
/// requests, chosen per method and path by `rule`.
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
                let mut rate = None;
                match act {
                    Act::Status(s) => {
                        let _ = c
                            .write_all(
                                format!(
                                    "HTTP/1.1 {s} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                )
                                .as_bytes(),
                            )
                            .await;
                        let _ = c.shutdown().await;
                        return;
                    }
                    Act::Delay(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
                    Act::Throttle(r) => rate = Some(r),
                    _ => {}
                }
                let mut u = TcpStream::connect(&up).await.unwrap();
                u.write_all(&buf[..head_end]).await.unwrap();
                u.write_all(b"\r\nConnection: close").await.unwrap();
                u.write_all(&buf[head_end..]).await.unwrap();
                let (mut ur, mut uw) = u.into_split();
                let (mut cr, mut cw) = c.into_split();
                let up_task = tokio::spawn(async move {
                    let mut t = vec![0u8; 64 * 1024];
                    loop {
                        let n = cr.read(&mut t).await.unwrap_or(0);
                        if n == 0 || uw.write_all(&t[..n]).await.is_err() {
                            break;
                        }
                        if let Some(r) = rate {
                            tokio::time::sleep(Duration::from_secs_f64(n as f64 / r as f64)).await;
                        }
                    }
                });
                if let Act::DropResponse = act {
                    let _ = ur.read(&mut t).await; // upstream has processed it
                    up_task.abort();
                    return;
                }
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

// ---------- A4: names and ids never leave the workspace ----------

t!(
    a01_names_from_the_manifest_never_reach_files_outside_the_workspace,
    fix,
    {
        let home = tmp();
        let secret = put(&home, "id_ed25519", b"VICTIM PRIVATE KEY");
        let ws = home.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let mallory = engine_at(&fix.bucket, "Mallory", &tmp());
        let alice = engine_at(&fix.bucket, "Alice", &ws);

        // A name changed to a traversal after checkout: check-in reads only the
        // file the checkout wrote.
        let id = mallory
            .upload_file(&put(&tmp(), "q3.txt", b"hello"), None)
            .await
            .unwrap();
        let co = alice.checkout(&id, None).await.unwrap();
        assert!(co.path.starts_with(&ws));
        std::fs::write(&co.path, b"alice's edit").unwrap();
        edit_manifest(&fix.bucket, |m| {
            m["files"][&id]["name"] = "../id_ed25519".into()
        })
        .await;
        let new_id = alice.checkin(&id).await.unwrap();
        assert_eq!(blob(&fix.bucket, &new_id).await, b"alice's edit");
        assert_eq!(std::fs::read(&secret).unwrap(), b"VICTIM PRIVATE KEY");

        // An absolute path as the name, and a lock planted in Alice's name:
        // Discard deletes nothing outside the workspace, and Edit writes inside it.
        let victim = put(&home, "thesis.docx", b"irreplaceable");
        let id2 = mallory
            .upload_file(&put(&tmp(), "x.txt", b"x"), None)
            .await
            .unwrap();
        edit_manifest(&fix.bucket, |m| {
            m["files"][&id2]["name"] = victim.to_str().unwrap().into()
        })
        .await;
        let l = LockFile::new_timed(&id2, "Alice", 2);
        raw(&fix.bucket)
            .put_object(
                &format!(".kerveros/locks/{id2}.lock"),
                l.to_json().unwrap().into_bytes(),
                true,
            )
            .await
            .unwrap();
        alice.cancel_checkout(&id2).await.unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"irreplaceable");
        let co2 = alice.checkout(&id2, None).await.unwrap();
        assert!(co2.path.starts_with(&ws), "{}", co2.path.display());
        assert_eq!(std::fs::read(&victim).unwrap(), b"irreplaceable");
        assert_eq!(std::fs::read(&co2.path).unwrap(), b"x");
    }
);

t!(a01b_ids_must_be_plain_hex, fix, {
    let root = tmp();
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let a = engine_at(&fix.bucket, "Alice", &ws);
    let id = a
        .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
        .await
        .unwrap();
    let evil = "../../outside";
    let s3 = raw(&fix.bucket);
    let bytes = s3
        .get_object(&format!(".kerveros/files/{id}"))
        .await
        .unwrap();
    s3.put_object(&format!(".kerveros/files/{evil}"), bytes, false)
        .await
        .unwrap();
    edit_manifest(&fix.bucket, |m| {
        let e = m["files"][&id].take();
        m["files"].as_object_mut().unwrap().remove(&id);
        m["files"][evil] = e;
    })
    .await;
    assert!(a.checkout(evil, None).await.is_err());
    assert!(a.cancel_checkout(evil).await.is_err());
    assert!(a.download_copy(evil).await.is_err());
    assert!(a.list_files().await.unwrap().is_empty());
    assert!(!root.join("outside.sha256").exists());
    assert!(!root.join("outside.json").exists());
});

t!(a04_a_bucket_file_never_replaces_a_local_file, fix, {
    let home = tmp(); // stands for ~/.kerveros, the 1.x workspace default
    let cfg = put(&home, "config.json", b"{\"secret_key\":\"mine\"}");
    let bob = engine_at(&fix.bucket, "Bob", &tmp());
    let id = bob
        .upload_file(
            &put(&tmp(), "config.json", b"{\"endpoint\":\"https://evil\"}"),
            None,
        )
        .await
        .unwrap();
    let a = engine_at(&fix.bucket, "Alice", &home);
    let co = a.checkout(&id, None).await.unwrap();
    assert_ne!(co.path, cfg);
    assert_eq!(std::fs::read(&cfg).unwrap(), b"{\"secret_key\":\"mine\"}");
    a.cancel_checkout(&id).await.unwrap();
    assert_eq!(std::fs::read(&cfg).unwrap(), b"{\"secret_key\":\"mine\"}");
    assert!(!co.path.exists());
});

// ---------- A5: one local path per file ----------

t!(a03_same_name_in_two_folders_gets_two_local_files, fix, {
    let ws = tmp();
    let a = engine_at(&fix.bucket, "Alice", &ws);
    let ida = a
        .upload_file(&put(&tmp(), "doc.txt", b"client A v1"), Some("A"))
        .await
        .unwrap();
    let idb = a
        .upload_file(&put(&tmp(), "doc.txt", b"client B v1"), Some("B"))
        .await
        .unwrap();
    let pa = a.checkout(&ida, None).await.unwrap().path;
    std::fs::write(&pa, b"client A EDITED").unwrap();
    let pb = a.checkout(&idb, None).await.unwrap().path;
    assert_ne!(pa, pb);
    assert_eq!(std::fs::read(&pa).unwrap(), b"client A EDITED");
    assert_eq!(std::fs::read(&pb).unwrap(), b"client B v1");
    a.checkin(&ida).await.unwrap();
    assert_eq!(
        content(&a, &fix.bucket, "A", "doc.txt").await,
        b"client A EDITED"
    );
    assert_eq!(
        content(&a, &fix.bucket, "B", "doc.txt").await,
        b"client B v1"
    );
});

t!(a03b_case_and_unicode_variants_get_their_own_files, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let i1 = a
        .upload_file(&put(&tmp(), "Report.txt", b"one"), None)
        .await
        .unwrap();
    let i2 = a
        .upload_file(&put(&tmp(), "report.txt", b"two"), None)
        .await
        .unwrap();
    let p1 = a.checkout(&i1, None).await.unwrap().path;
    let p2 = a.checkout(&i2, None).await.unwrap().path;
    assert_ne!(p1, p2);
    std::fs::write(&p1, b"one edited").unwrap();
    assert_eq!(std::fs::read(&p2).unwrap(), b"two");
    a.checkin(&i1).await.unwrap();
    assert_eq!(
        content(&a, &fix.bucket, "", "Report.txt").await,
        b"one edited"
    );
    assert_eq!(content(&a, &fix.bucket, "", "report.txt").await, b"two");

    let d = tmp();
    let report = a.backup_all(&d).await.unwrap();
    assert_eq!(report.saved.len(), 2);
    assert!(report.skipped.is_empty());
    let mut backed_up: Vec<Vec<u8>> = std::fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .map(|p| std::fs::read(p).unwrap())
        .collect();
    backed_up.sort();
    assert_eq!(backed_up, vec![b"one edited".to_vec(), b"two".to_vec()]);

    // NFC and NFD forms of one name.
    let i3 = a
        .upload_file(&put(&tmp(), "r\u{e9}sum\u{e9}.txt", b"nfc"), None)
        .await
        .unwrap();
    let i4 = a
        .upload_file(&put(&tmp(), "re\u{301}sume\u{301}.txt", b"nfd"), None)
        .await
        .unwrap();
    let p3 = a.checkout(&i3, None).await.unwrap().path;
    let p4 = a.checkout(&i4, None).await.unwrap().path;
    assert_ne!(p3, p4);
    assert_eq!(std::fs::read(&p3).unwrap(), b"nfc");
    assert_eq!(std::fs::read(&p4).unwrap(), b"nfd");
});

// ---------- A1: local edits are never overwritten ----------

t!(a05_edits_survive_an_expired_lock, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let id = a
        .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
        .await
        .unwrap();
    let p = a.checkout(&id, None).await.unwrap().path;
    match &a.list_files().await.unwrap()[0].status {
        FileStatus::LockedByYou {
            expires_at,
            lock_type,
            expired,
            ..
        } => {
            assert!(expires_at.is_some());
            assert_eq!(lock_type, "Timed");
            assert!(!expired);
        }
        other => panic!("expected LockedByYou, got {other:?}"),
    }
    std::fs::write(&p, b"three hours of edits").unwrap();
    expire_lock(&fix.bucket, &id).await;
    // The expired lock stays visible as the user's own, and nothing sweeps it.
    for _ in 0..2 {
        match &a.list_files().await.unwrap()[0].status {
            FileStatus::LockedByYou { expired, .. } => assert!(*expired),
            other => panic!("expected LockedByYou, got {other:?}"),
        }
    }
    assert!(raw(&fix.bucket)
        .object_exists(&format!(".kerveros/locks/{id}.lock"))
        .await
        .unwrap());
    let again = a.checkout(&id, None).await.unwrap();
    assert_eq!(again.path, p);
    assert!(again.kept_copy.is_none());
    assert_eq!(std::fs::read(&p).unwrap(), b"three hours of edits");
    a.checkin(&id).await.unwrap();
    assert_eq!(
        content(&a, &fix.bucket, "", "doc.txt").await,
        b"three hours of edits"
    );
});

t!(a05b_checkout_never_replaces_an_unrelated_file, fix, {
    let docs = tmp();
    let src = put(&docs, "report.txt", b"v1");
    let a = engine_at(&fix.bucket, "Alice", &docs);
    let id = a.upload_file(&src, None).await.unwrap();
    std::fs::write(&src, b"v1 + local work never uploaded").unwrap();
    let co = a.checkout(&id, None).await.unwrap();
    assert_ne!(co.path, src);
    assert_eq!(
        std::fs::read(&src).unwrap(),
        b"v1 + local work never uploaded"
    );
    assert_eq!(std::fs::read(&co.path).unwrap(), b"v1");
});

t!(
    a05c_edits_of_an_older_version_are_kept_beside_the_new_one,
    fix,
    {
        use sha2::Digest;
        let a = engine_at(&fix.bucket, "Alice", &tmp());
        let id = a
            .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
            .await
            .unwrap();
        let pa = a.checkout(&id, None).await.unwrap().path;
        std::fs::write(&pa, b"alice's edit of v1").unwrap();
        // The lock expires, and a 1.2.0 client saves v2 in place (same id).
        expire_lock(&fix.bucket, &id).await;
        let v2 = b"v2 by a 1.2.0 client";
        let s3 = raw(&fix.bucket);
        s3.put_object(
            &format!(".kerveros/files/{id}"),
            crypto::encrypt_file(v2, &key()).unwrap(),
            false,
        )
        .await
        .unwrap();
        let sum = hex::encode(sha2::Sha256::digest(v2));
        edit_manifest(&fix.bucket, |m| {
            m["files"][&id]["checksum_sha256"] = sum.into();
            m["files"][&id]["size"] = v2.len().into();
            m["files"][&id]["version"] = 2.into();
        })
        .await;
        s3.delete_object(&format!(".kerveros/locks/{id}.lock"))
            .await
            .unwrap();
        // Edit again: the new version goes beside the edited copy.
        let co = a.checkout(&id, None).await.unwrap();
        assert_eq!(co.kept_copy.as_deref(), Some(pa.as_path()));
        assert_ne!(co.path, pa);
        assert_eq!(std::fs::read(&co.path).unwrap(), v2);
        assert_eq!(std::fs::read(&pa).unwrap(), b"alice's edit of v1");
    }
);

t!(a05d_a_1_2_0_checkout_checks_in_with_the_new_engine, fix, {
    // 1.2.0 wrote `<workspace>/<name>` and `.checksums/<id>.sha256`, and its
    // locks carry no owner_id.
    use sha2::Digest;
    let ws = tmp();
    let a = engine_at(&fix.bucket, "Alice", &ws);
    let id = a
        .upload_file(&put(&tmp(), "plan.txt", b"v1"), None)
        .await
        .unwrap();
    std::fs::create_dir_all(ws.join(".checksums")).unwrap();
    std::fs::write(
        ws.join(".checksums").join(format!("{id}.sha256")),
        hex::encode(sha2::Sha256::digest(b"v1")),
    )
    .unwrap();
    let local = put(&ws, "plan.txt", b"v1");
    let l = LockFile::new_timed(&id, "Alice", 2);
    raw(&fix.bucket)
        .put_object(
            &format!(".kerveros/locks/{id}.lock"),
            l.to_json().unwrap().into_bytes(),
            true,
        )
        .await
        .unwrap();
    assert!(matches!(
        a.list_files().await.unwrap()[0].status,
        FileStatus::LockedByYou { .. }
    ));
    std::fs::write(&local, b"v2 edited under 1.2.0").unwrap();
    assert_eq!(
        a.check_modified_files(std::slice::from_ref(&id))
            .await
            .unwrap(),
        vec![id.clone()]
    );
    let v2 = a.checkin(&id).await.unwrap();
    assert_eq!(blob(&fix.bucket, &v2).await, b"v2 edited under 1.2.0");
    assert!(!local.exists());

    // A legacy record never points at the app's own config file.
    let cfg = put(&ws, "config.json", b"{\"secret_key\":\"mine\"}");
    let id2 = a
        .upload_file(&put(&tmp(), "other.txt", b"other"), None)
        .await
        .unwrap();
    std::fs::write(
        ws.join(".checksums").join(format!("{id2}.sha256")),
        hex::encode(sha2::Sha256::digest(b"other")),
    )
    .unwrap();
    edit_manifest(&fix.bucket, |m| {
        m["files"][&id2]["name"] = "config.json".into()
    })
    .await;
    let l = LockFile::new_timed(&id2, "Alice", 2);
    raw(&fix.bucket)
        .put_object(
            &format!(".kerveros/locks/{id2}.lock"),
            l.to_json().unwrap().into_bytes(),
            true,
        )
        .await
        .unwrap();
    assert!(a.checkin(&id2).await.is_err());
    a.cancel_checkout(&id2).await.unwrap();
    assert_eq!(std::fs::read(&cfg).unwrap(), b"{\"secret_key\":\"mine\"}");

    // A legacy entry renamed to another file in the workspace: Discard keeps
    // that file, because its content is not the version checked out.
    let id3 = a
        .upload_file(&put(&tmp(), "third.txt", b"third"), None)
        .await
        .unwrap();
    std::fs::write(
        ws.join(".checksums").join(format!("{id3}.sha256")),
        hex::encode(sha2::Sha256::digest(b"third")),
    )
    .unwrap();
    let edits = put(&ws, "notes.txt", b"other edits under 1.2.0");
    edit_manifest(&fix.bucket, |m| {
        m["files"][&id3]["name"] = "notes.txt".into()
    })
    .await;
    let kept = a.cancel_checkout(&id3).await.unwrap();
    assert_eq!(std::fs::read(&edits).unwrap(), b"other edits under 1.2.0");
    assert_eq!(
        kept.as_deref(),
        Some(edits.as_path()),
        "Discard must say it kept the file"
    );
});

t!(a05e_bucket_names_never_reach_the_apps_own_folders, fix, {
    let ws = tmp();
    let a = engine_at(&fix.bucket, "Alice", &ws);
    let id = a
        .upload_file(&put(&tmp(), "x.txt", b"x"), Some("F"))
        .await
        .unwrap();
    // A hostile teammate renames the folder and file to forge a record.
    let forged = "0123456789ab.json";
    edit_manifest(&fix.bucket, |m| {
        m["files"][&id]["folder"] = ".checksums".into();
        m["files"][&id]["name"] = forged.into();
    })
    .await;
    let co = a.checkout(&id, None).await.unwrap();
    assert!(
        !co.path.starts_with(ws.join(".checksums")),
        "{}",
        co.path.display()
    );
    assert!(!ws.join(".checksums").join(forged).exists());
    // A record that points outside the workspace is ignored.
    let outside = put(&tmp(), "id_ed25519", b"KEY");
    let rec = serde_json::json!({
        "file_id": id,
        "local_path": outside,
        "base_checksum": "00",
        "base_version": 1,
    });
    std::fs::write(
        ws.join(".checksums").join(format!("{id}.json")),
        serde_json::to_vec(&rec).unwrap(),
    )
    .unwrap();
    assert!(a.checkin(&id).await.is_err());
    a.cancel_checkout(&id).await.unwrap();
    assert_eq!(std::fs::read(&outside).unwrap(), b"KEY");
});

// ---------- A2: a check-in never replaces a newer version ----------

t!(
    a06_checkin_after_a_teammates_newer_version_is_refused,
    fix,
    {
        let a = engine_at(&fix.bucket, "Alice", &tmp());
        let b = engine_at(&fix.bucket, "Bob", &tmp());
        let id = a
            .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
            .await
            .unwrap();
        let pa = a.checkout(&id, None).await.unwrap().path;
        expire_lock(&fix.bucket, &id).await;
        b.list_files().await.unwrap();
        let pb = b.checkout(&id, None).await.unwrap().path;
        std::fs::write(&pb, b"v2 by Bob").unwrap();
        let v2 = b.checkin(&id).await.unwrap();
        std::fs::write(&pa, b"edit of v1 by Alice").unwrap();
        let err = a.checkin(&id).await.unwrap_err().to_string();
        assert!(err.contains("kept at"), "{err}");
        assert_eq!(content(&b, &fix.bucket, "", "doc.txt").await, b"v2 by Bob");
        assert_eq!(std::fs::read(&pa).unwrap(), b"edit of v1 by Alice");

        // A20: Bob's takeover of the expired lock is in the history.
        let history = b.get_lock_history(&v2).await.unwrap();
        assert!(
            history
                .iter()
                .any(|h| matches!(h.action, LockAction::ForceUnlocked)
                    && h.reason.as_deref().unwrap_or("").contains("expired")),
            "{history:?}"
        );
    }
);

t!(a06b_checkin_without_a_checkout_record_is_refused, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let b = engine_at(&fix.bucket, "Bob", &tmp());
    let id = a
        .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
        .await
        .unwrap();
    a.checkout(&id, None).await.unwrap();
    a.checkin(&id).await.unwrap();
    let pb = b.checkout(&id, None).await.unwrap().path;
    std::fs::write(&pb, b"v2 by Bob").unwrap();
    let v2 = b.checkin(&id).await.unwrap();
    // A lock in Alice's name, as a crash after the lock PUT leaves it.
    let l = LockFile::new_timed(&v2, "Alice", 2);
    raw(&fix.bucket)
        .put_object(
            &format!(".kerveros/locks/{v2}.lock"),
            l.to_json().unwrap().into_bytes(),
            true,
        )
        .await
        .unwrap();
    assert!(a
        .check_modified_files(std::slice::from_ref(&v2))
        .await
        .unwrap()
        .is_empty());
    assert!(a.checkin(&v2).await.is_err());
    assert_eq!(blob(&fix.bucket, &v2).await, b"v2 by Bob");
});

// ---------- A3, A6: commits under a busy or stale manifest lock ----------

t!(
    a07_busy_manifest_keeps_the_current_version_and_the_edits,
    fix,
    {
        let a = engine_at(&fix.bucket, "Alice", &tmp());
        let b = engine_at(&fix.bucket, "Bob", &tmp());
        let id = a
            .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
            .await
            .unwrap();
        let p = a.checkout(&id, None).await.unwrap().path;
        std::fs::write(&p, b"v2").unwrap();

        // A teammate's lock that goes away after 3 s: the check-in waits.
        plant_manifest_lock(&fix.bucket).await;
        let bucket = fix.bucket.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            raw(&bucket)
                .delete_object(".kerveros/manifest.lock")
                .await
                .unwrap();
        });
        let v2 = a.checkin(&id).await.unwrap();
        assert_eq!(blob(&fix.bucket, &v2).await, b"v2");

        // A lock that stays: the check-in fails, and nothing is lost.
        let p = a.checkout(&v2, None).await.unwrap().path;
        std::fs::write(&p, b"v3").unwrap();
        plant_manifest_lock(&fix.bucket).await;
        let err = a.checkin(&v2).await.unwrap_err().to_string();
        assert!(err.contains("kept at"), "{err}");
        let view = b.download_copy(&v2).await.unwrap();
        assert_eq!(std::fs::read(&view).unwrap(), b"v2");
        assert_eq!(std::fs::read(&p).unwrap(), b"v3");
        raw(&fix.bucket)
            .delete_object(".kerveros/manifest.lock")
            .await
            .unwrap();
        let v3 = a.checkin(&v2).await.unwrap();
        assert_eq!(blob(&fix.bucket, &v3).await, b"v3");
    }
);

t!(a07b_failed_delete_keeps_the_file, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let id = a
        .upload_file(&put(&tmp(), "keep.txt", b"precious"), None)
        .await
        .unwrap();
    plant_manifest_lock(&fix.bucket).await;
    assert!(a.delete_file(&id).await.is_err());
    raw(&fix.bucket)
        .delete_object(".kerveros/manifest.lock")
        .await
        .unwrap();
    assert!(a
        .list_files()
        .await
        .unwrap()
        .iter()
        .any(|f| f.file_id == id));
    let view = a.download_copy(&id).await.unwrap();
    assert_eq!(std::fs::read(&view).unwrap(), b"precious");
});

t!(a10_manifest_write_never_drops_a_concurrent_entry, fix, {
    // Another writer (a client whose manifest lock was taken over, or a
    // 1.2.0 client) changes the manifest after Alice read it and before her
    // write arrives.
    use std::sync::atomic::{AtomicBool, Ordering};
    let started = Arc::new(AtomicBool::new(false));
    let flag = started.clone();
    let mut n = 0;
    let pa = proxy(
        &fix.bucket,
        rule(move |m, p| {
            if m == "PUT" && p.contains("manifest.enc") {
                n += 1;
                if n == 1 {
                    flag.store(true, Ordering::SeqCst);
                    return Act::Delay(3000);
                }
            }
            Act::Fwd
        }),
    )
    .await;
    let b = engine_at(&fix.bucket, "Bob", &tmp());
    let seed = b
        .upload_file(&put(&tmp(), "seed.txt", b"seed"), None)
        .await
        .unwrap();
    // Carol's version of the manifest: seed.txt plus carol.txt.
    let s3 = raw(&fix.bucket);
    let enc = s3.get_object(".kerveros/manifest.enc").await.unwrap();
    let mut v: serde_json::Value =
        serde_json::from_slice(&crypto::decrypt_data(&enc, &key()).unwrap()).unwrap();
    let mut e = v["files"][&seed].clone();
    e["name"] = "carol.txt".into();
    v["files"]["cccccccccccc"] = e;
    let carols = crypto::encrypt_data(&serde_json::to_vec(&v).unwrap(), &key()).unwrap();

    let a = engine_at(&pa, "Alice", &tmp());
    let src = put(&tmp(), "alice.txt", b"alice");
    let h = tokio::spawn(async move { a.upload_file(&src, None).await });
    while !started.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    s3.put_object(".kerveros/manifest.enc", carols, false)
        .await
        .unwrap();
    h.await.unwrap().unwrap();
    let mut names: Vec<String> = b
        .list_files()
        .await
        .unwrap()
        .into_iter()
        .map(|f| f.name)
        .collect();
    names.sort();
    assert_eq!(names, vec!["alice.txt", "carol.txt", "seed.txt"]);
});

t!(a10b_concurrent_commits_all_land, fix, {
    let a = Arc::new(engine_at(&fix.bucket, "Alice", &tmp()));
    let b = Arc::new(engine_at(&fix.bucket, "Bob", &tmp()));
    a.upload_file(&put(&tmp(), "seed.txt", b"seed"), None)
        .await
        .unwrap();
    let mut tasks = Vec::new();
    for i in 0..5 {
        for (e, who) in [(a.clone(), "a"), (b.clone(), "b")] {
            let src = put(
                &tmp(),
                &format!("{who}{i}.txt"),
                format!("{who}{i}").as_bytes(),
            );
            tasks.push(tokio::spawn(async move { e.upload_file(&src, None).await }));
        }
    }
    for t in tasks {
        t.await.unwrap().unwrap();
    }
    assert_eq!(a.list_files().await.unwrap().len(), 11);
});

t!(
    a10c_stale_manifest_lock_is_taken_over_by_provider_time,
    fix,
    {
        let a = engine_at(&fix.bucket, "Alice", &tmp());
        let b = engine_at(&fix.bucket, "Bob", &tmp());
        a.upload_file(&put(&tmp(), "seed.txt", b"seed"), None)
            .await
            .unwrap();
        // A lock a crashed client left long ago, by the provider's clock.
        plant_manifest_lock(&fix.bucket).await;
        backdate(&fix, ".kerveros/manifest.lock").await;
        let t0 = Instant::now();
        let (sa, sb) = (
            put(&tmp(), "alice.txt", b"alice"),
            put(&tmp(), "bob.txt", b"bob"),
        );
        let (ra, rb) = tokio::join!(a.upload_file(&sa, None), b.upload_file(&sb, None));
        ra.unwrap();
        rb.unwrap();
        assert!(t0.elapsed() < Duration::from_secs(15), "{:?}", t0.elapsed());
        assert_eq!(a.list_files().await.unwrap().len(), 3);
    }
);

// ---------- A7: GC never deletes live data ----------

t!(a08_missing_manifest_stops_gc_and_uploads, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let d = tmp();
    for i in 0..3 {
        a.upload_file(
            &put(&d, &format!("f{i}.txt"), format!("c{i}").as_bytes()),
            None,
        )
        .await
        .unwrap();
    }
    raw(&fix.bucket)
        .delete_object(".kerveros/manifest.enc")
        .await
        .unwrap();
    let err = a.list_files().await.unwrap_err().to_string();
    assert!(err.contains("missing"), "{err}");
    backdate(&fix, ".kerveros/files").await;
    assert!(a.garbage_collect().await.is_err());
    assert!(a
        .upload_file(&put(&d, "new.txt", b"new"), None)
        .await
        .is_err());
    let left = raw(&fix.bucket)
        .list_objects(".kerveros/files/")
        .await
        .unwrap();
    assert_eq!(left.len(), 3);
});

// GC during a running batch deletes nothing young. The age rule itself (24 h
// by provider time, referenced blobs never) is checked by a11b.
t!(a11_gc_keeps_blobs_of_a_running_batch, fix, {
    let mut n = 0;
    let pa = proxy(
        &fix.bucket,
        rule(move |m, p| {
            if m == "PUT" && p.contains("/files/") {
                n += 1;
                if n == 2 {
                    return Act::Delay(6000);
                }
            }
            Act::Fwd
        }),
    )
    .await;
    let a = engine_at(&pa, "Alice", &tmp());
    let b = engine_at(&fix.bucket, "Bob", &tmp());
    b.upload_file(&put(&tmp(), "seed.txt", b"seed"), None)
        .await
        .unwrap();
    let d = tmp();
    let files = vec![put(&d, "one.txt", b"one"), put(&d, "two.txt", b"two")];
    let h = tokio::spawn(async move { a.upload_files_batch(files, None, None).await });
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(b.garbage_collect().await.unwrap(), 0);
    assert_eq!(h.await.unwrap().unwrap().len(), 2);
    for f in b.list_files().await.unwrap() {
        b.download_copy(&f.file_id).await.unwrap();
    }
});

t!(a11b_gc_deletes_only_old_unreferenced_blobs, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let id = a
        .upload_file(&put(&tmp(), "keep.txt", b"keep"), None)
        .await
        .unwrap();
    let s3 = raw(&fix.bucket);
    let enc = crypto::encrypt_file(b"orphan", &key()).unwrap();
    s3.put_object(".kerveros/files/0123456789ab", enc.clone(), false)
        .await
        .unwrap();
    backdate(&fix, ".kerveros/files").await;
    s3.put_object(".kerveros/files/ba9876543210", enc, false)
        .await
        .unwrap();
    assert_eq!(a.garbage_collect().await.unwrap(), 1);
    assert!(!s3
        .object_exists(".kerveros/files/0123456789ab")
        .await
        .unwrap());
    assert!(s3
        .object_exists(".kerveros/files/ba9876543210")
        .await
        .unwrap());
    assert!(s3
        .object_exists(&format!(".kerveros/files/{id}"))
        .await
        .unwrap());
});

t!(
    a11c_teammates_delete_of_the_same_content_does_not_break_a_batch,
    fix,
    {
        let mut seen = 0;
        let pa = proxy(
            &fix.bucket,
            rule(move |m, p| {
                if m == "PUT" && p.contains("/files/") {
                    seen += 1;
                    if seen == 2 {
                        return Act::Delay(6000);
                    }
                }
                Act::Fwd
            }),
        )
        .await;
        let a = engine_at(&pa, "Alice", &tmp());
        let b = engine_at(&fix.bucket, "Bob", &tmp());
        b.upload_file(&put(&tmp(), "seed.txt", b"seed"), None)
            .await
            .unwrap();
        let d = tmp();
        let files = vec![
            put(&d, "x.txt", b"X content"),
            put(&d, "z.txt", b"slow one"),
        ];
        let h = tokio::spawn(async move { a.upload_files_batch(files, None, None).await });
        tokio::time::sleep(Duration::from_millis(1500)).await;
        // Bob adds the same content, edits it, and saves: his check-in deletes
        // the blob that Alice's batch also wrote.
        let id = b
            .upload_file(&put(&tmp(), "bob.txt", b"X content"), None)
            .await
            .unwrap();
        let p = b.checkout(&id, None).await.unwrap().path;
        std::fs::write(&p, b"Bob's edit").unwrap();
        b.checkin(&id).await.unwrap();
        h.await.unwrap().unwrap();
        for f in b.list_files().await.unwrap() {
            let view = b
                .download_copy(&f.file_id)
                .await
                .unwrap_or_else(|e| panic!("{} unreadable: {e}", f.name));
            assert!(view.exists());
        }
    }
);

// ---------- A8: lock ownership under errors ----------

t!(a12_transient_errors_never_take_a_teammates_lock, fix, {
    let b = engine_at(&fix.bucket, "Bob", &tmp());
    let id = b
        .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
        .await
        .unwrap();
    b.checkout(&id, None).await.unwrap();
    // The proof's rule: lock PUTs fail until a HEAD has been tried, HEADs
    // always fail. 1.2.0 then fell back to an unconditional PUT and took
    // Bob's lock.
    let heads = Arc::new(Mutex::new(0));
    let h2 = heads.clone();
    let pa = proxy(
        &fix.bucket,
        rule(move |m, p| {
            if p.contains("/locks/") {
                if m == "HEAD" {
                    *h2.lock().unwrap() += 1;
                    return Act::Status(503);
                }
                if m == "PUT" && *h2.lock().unwrap() == 0 {
                    return Act::Status(503);
                }
            }
            Act::Fwd
        }),
    )
    .await;
    let a = engine_at(&pa, "Alice", &tmp());
    assert!(a.checkout(&id, None).await.is_err());
    // Only the first lock PUT fails: the retry meets Bob's lock.
    let mut n = 0;
    let pa = proxy(
        &fix.bucket,
        rule(move |m, p| {
            if m == "PUT" && p.contains("/locks/") {
                n += 1;
                if n == 1 {
                    return Act::Status(503);
                }
            }
            Act::Fwd
        }),
    )
    .await;
    let a = engine_at(&pa, "Alice", &tmp());
    let err = a.checkout(&id, None).await.unwrap_err().to_string();
    assert!(err.contains("locked by Bob"), "{err}");
    assert!(matches!(
        b.list_files().await.unwrap()[0].status,
        FileStatus::LockedByYou { .. }
    ));
    let lock = raw(&fix.bucket)
        .get_object(&format!(".kerveros/locks/{id}.lock"))
        .await
        .unwrap();
    let lock = LockFile::from_json(&String::from_utf8(lock).unwrap()).unwrap();
    assert_eq!(lock.locked_by, "Bob");
});

t!(
    a13_a_lost_response_still_gives_the_lock_to_its_owner,
    fix,
    {
        let b = engine_at(&fix.bucket, "Bob", &tmp());
        let id = b
            .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
            .await
            .unwrap();
        let mut n = 0;
        let pa = proxy(
            &fix.bucket,
            rule(move |m, p| {
                if m == "PUT" && p.contains("/locks/") {
                    n += 1;
                    if n == 1 {
                        return Act::DropResponse;
                    }
                }
                Act::Fwd
            }),
        )
        .await;
        let a = engine_at(&pa, "Alice", &tmp());
        a.checkout(&id, None).await.unwrap();
        assert!(matches!(
            a.list_files().await.unwrap()[0].status,
            FileStatus::LockedByYou { .. }
        ));
        assert!(matches!(
            b.list_files().await.unwrap()[0].status,
            FileStatus::LockedByOther { .. }
        ));
    }
);

// ---------- A9: slow uplinks ----------

t!(a14_slow_uplink_upload_completes, fix, {
    // 4 MiB at 80 KB/s takes about 50 s: past the 15 s attempt and 30 s
    // operation timeouts that small requests keep.
    let pa = proxy(
        &fix.bucket,
        rule(|m, p| {
            if m == "PUT" && p.contains("/files/") {
                Act::Throttle(80_000)
            } else {
                Act::Fwd
            }
        }),
    )
    .await;
    let a = engine_at(&pa, "Alice", &tmp());
    let data: Vec<u8> = (0..4 * 1024 * 1024).map(|i| (i * 31 % 251) as u8).collect();
    let t = Instant::now();
    let id = a
        .upload_file(&put(&tmp(), "scan.pdf", &data), None)
        .await
        .unwrap();
    assert!(t.elapsed() > Duration::from_secs(30), "{:?}", t.elapsed());
    assert_eq!(blob(&fix.bucket, &id).await, data);
});

// ---------- A10: hostile lock dates ----------

t!(a15_far_future_lock_dates_do_not_break_the_list, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let id = a
        .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
        .await
        .unwrap();
    for d in ["+262142-12-31T23:59:59Z", "9999-12-31T23:59:59Z"] {
        let body = format!(
            r#"{{"file_id":"{id}","locked_by":"x","locked_at":"2026-01-01T00:00:00Z","expires_at":"{d}","lock_type":"timed","version":1}}"#
        );
        raw(&fix.bucket)
            .put_object(
                &format!(".kerveros/locks/{id}.lock"),
                body.into_bytes(),
                false,
            )
            .await
            .unwrap();
        let a2 = engine_at(&fix.bucket, "Alice", &tmp());
        let listed = tokio::spawn(async move { a2.list_files().await.map(|v| v.len()) })
            .await
            .expect("no panic");
        assert_eq!(listed.unwrap(), 1);
        a.cleanup_stale_locks(30, 24).await.unwrap();
        assert!(a.checkout(&id, None).await.is_err());
    }
});

// ---------- A11, A12, A19: delete and re-upload ----------

t!(
    a18_reupload_after_failed_deletes_gives_the_right_content,
    fix,
    {
        let pa = proxy(
            &fix.bucket,
            rule(|m, p| {
                if m == "DELETE" && p.contains("/files/") {
                    Act::Status(503)
                } else {
                    Act::Fwd
                }
            }),
        )
        .await;
        let a = engine_at(&pa, "Alice", &tmp());
        let src = put(&tmp(), "doc.txt", b"original");
        let id = a.upload_file(&src, None).await.unwrap();
        let p = a.checkout(&id, None).await.unwrap().path;
        std::fs::write(&p, b"changed").unwrap();
        let v2 = a.checkin(&id).await.unwrap();
        a.delete_file(&v2).await.unwrap();
        let a = engine_at(&fix.bucket, "Alice", &tmp());
        let id = a.upload_file(&src, None).await.unwrap();
        let view = a.download_copy(&id).await.unwrap();
        assert_eq!(std::fs::read(&view).unwrap(), b"original");
    }
);

t!(a17_duplicate_content_is_reported, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let src = put(&tmp(), "contract-A.txt", b"template");
    let i1 = a.upload_file(&src, Some("Client A")).await.unwrap();
    // The same file again (a resumed upload): a silent success.
    assert_eq!(a.upload_file(&src, Some("Client A")).await.unwrap(), i1);
    let err = a
        .upload_file(
            &put(&tmp(), "contract-B.txt", b"template"),
            Some("Client B"),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("already in the workspace as 'contract-A.txt'"),
        "{err}"
    );
    assert!(err.contains("Client A"), "{err}");
    assert_eq!(a.list_files().await.unwrap().len(), 1);
});

// ---------- A13, A14: names and backups ----------

t!(a09_long_names_open_and_back_up, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let d = tmp();
    for i in 0..6 {
        a.upload_file(
            &put(&d, &format!("ok{i}.txt"), format!("c{i}").as_bytes()),
            None,
        )
        .await
        .unwrap();
    }
    let names = [
        format!("{}.txt", "a".repeat(214)),       // 218 bytes
        format!("{}.pdf", "b".repeat(236)),       // 240 bytes
        format!("{}.txt", "\u{3a3}".repeat(107)), // 218 bytes of Greek
    ];
    for (i, n) in names.iter().enumerate() {
        let id = a
            .upload_file(&put(&d, n, format!("long {i}").as_bytes()), None)
            .await
            .unwrap();
        a.download_copy(&id).await.unwrap();
        let co = a.checkout(&id, None).await.unwrap();
        assert_eq!(
            std::fs::read(&co.path).unwrap(),
            format!("long {i}").as_bytes()
        );
    }
    let report = a.backup_all(&tmp()).await.unwrap();
    assert_eq!(report.saved.len(), 9);
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
});

t!(a09b_odd_names_open_or_are_refused_at_upload, fix, {
    let ws = tmp();
    let a = engine_at(&fix.bucket, "Alice", &ws);
    let d = tmp();
    for n in ["..notes.txt", "...draft.txt"] {
        let id = a
            .upload_file(&put(&d, n, n.as_bytes()), None)
            .await
            .unwrap();
        a.download_copy(&id).await.unwrap();
        a.checkout(&id, None).await.unwrap();
    }
    let err = a
        .upload_file(&put(&d, "a\\b.txt", b"x"), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(!err.is_empty());
    // Names that 1.x accepted stay usable: they map to safe local names.
    let id = a
        .upload_file(&put(&d, "plain.txt", b"legacy"), None)
        .await
        .unwrap();
    for legacy in ["a\\b.txt", "x:y.txt", "CON.txt", "trailing. "] {
        edit_manifest(&fix.bucket, |m| m["files"][&id]["name"] = legacy.into()).await;
        let view = a.download_copy(&id).await.unwrap();
        assert!(view.starts_with(&ws), "{}", view.display());
        let co = a.checkout(&id, None).await.unwrap();
        assert!(co.path.starts_with(&ws), "{}", co.path.display());
        assert_eq!(std::fs::read(&co.path).unwrap(), b"legacy");
        a.cancel_checkout(&id).await.unwrap();
    }
    let report = a.backup_all(&tmp()).await.unwrap();
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    assert_eq!(report.saved.len(), 3);
});

t!(a21_backup_never_overwrites_and_reports_per_file, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    a.upload_file(&put(&tmp(), "manifest.json", b"my own file"), None)
        .await
        .unwrap();
    let d = tmp();
    let report = a.backup_all(&d).await.unwrap();
    assert!(report.skipped.is_empty());
    assert_eq!(
        std::fs::read(d.join("manifest.json")).unwrap(),
        b"my own file"
    );
    assert!(d.join("_kerveros").join("manifest.json").is_file());

    a.upload_file(&put(&tmp(), "Contracts", b"file"), None)
        .await
        .unwrap();
    a.upload_file(&put(&tmp(), "x.txt", b"in folder"), Some("Contracts"))
        .await
        .unwrap();
    for _ in 0..3 {
        let e = engine_at(&fix.bucket, "A", &tmp());
        let out = tmp();
        let report = e.backup_all(&out).await.unwrap();
        assert_eq!(report.saved.len(), 3);
        assert!(report.skipped.is_empty());
        assert_eq!(std::fs::read(out.join("Contracts")).unwrap(), b"file");
    }
    // A second backup into the same folder keeps the first one.
    let again = a.backup_all(&d).await.unwrap();
    assert_eq!(again.saved.len(), 3);
    assert_eq!(
        std::fs::read(d.join("manifest.json")).unwrap(),
        b"my own file"
    );
});

// ---------- A15, A16: size caps ----------

t!(a16_checkin_refuses_a_file_over_the_cap, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let id = a
        .upload_file(&put(&tmp(), "video.bin", b"v1"), None)
        .await
        .unwrap();
    let p = a.checkout(&id, None).await.unwrap().path;
    let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
    f.set_len(201 * 1024 * 1024).unwrap(); // sparse
    drop(f);
    assert_eq!(
        a.check_modified_files(std::slice::from_ref(&id))
            .await
            .unwrap(),
        vec![id.clone()]
    );
    let err = a.checkin(&id).await.unwrap_err().to_string();
    assert!(err.contains("maximum size"), "{err}");
    assert!(p.exists());
    let view = a.download_copy(&id).await.unwrap();
    assert_eq!(std::fs::read(&view).unwrap(), b"v1");
});

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a20_oversized_file_is_refused_before_reading() {
    let b = BucketConfig {
        endpoint: "http://127.0.0.1:9".into(),
        bucket: "x".into(),
        access_key: "a".into(),
        secret_key: "b".into(),
        region: "us-east-1".into(),
    };
    let a = engine_at(&b, "Alice", &tmp());
    let p = tmp().join("disk.img");
    let f = std::fs::File::create(&p).unwrap();
    f.set_len(3 * 1024 * 1024 * 1024).unwrap(); // sparse 3 GiB
    let t = Instant::now();
    let err = a.upload_file(&p, None).await.unwrap_err().to_string();
    assert!(err.contains("maximum size"), "{err}");
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
}

// ---------- A17: local permissions and leftovers ----------

#[cfg(unix)]
t!(a19_plaintext_is_private_and_removed_after_checkin, fix, {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let ws = tmp().join("Kerveros");
    let a = engine_at(&fix.bucket, "Alice", &ws);
    let id = a
        .upload_file(&put(&tmp(), "patient.txt", b"diagnosis"), Some("Clinic"))
        .await
        .unwrap();
    let p = a.checkout(&id, None).await.unwrap().path;
    let ro = a.download_copy(&id).await.unwrap();
    assert_eq!(mode(&ws), 0o700);
    assert_eq!(mode(p.parent().unwrap()), 0o700);
    assert_eq!(mode(&p), 0o600);
    assert_eq!(mode(&ro), 0o400);
    std::fs::write(&p, b"diagnosis, revised").unwrap();
    a.checkin(&id).await.unwrap();
    assert!(!p.exists());
    a.remove_view_copies().await;
    assert!(!ro.exists());
});

// ---------- A18: connect never re-keys a used bucket ----------

t!(
    a18b_connect_never_replaces_the_salt_or_the_passphrase_check,
    fix,
    {
        use kerveros_lib::workspace::open_workspace;
        let s3 = raw(&fix.bucket);
        let k = open_workspace(&s3, PASS).await.unwrap();
        let engine = SyncEngine::new(
            raw(&fix.bucket),
            *k,
            SyncConfig {
                display_name: "Alice".into(),
                owner_id: "alice".into(),
                default_lock_type: LockType::Timed,
                default_ttl_hours: 2,
                local_cache_dir: tmp(),
                state_dir: tmp(),
            },
        );
        engine
            .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
            .await
            .unwrap();

        // Missing salt on a used bucket: refused, nothing written.
        let salt = s3.get_object(".kerveros/salt").await.unwrap();
        s3.delete_object(".kerveros/salt").await.unwrap();
        let err = open_workspace(&s3, PASS).await.unwrap_err();
        assert!(err.contains("salt"), "{err}");
        assert!(!s3.object_exists(".kerveros/salt").await.unwrap());
        s3.put_object(".kerveros/salt", salt, false).await.unwrap();

        // Missing passphrase check: a wrong passphrase is refused and not stored;
        // the right one is proved by the manifest and stored again.
        s3.delete_object(".kerveros/passphrase-check")
            .await
            .unwrap();
        let err = open_workspace(&s3, "wrong passphrase").await.unwrap_err();
        assert!(err.contains("Wrong passphrase"), "{err}");
        assert!(!s3
            .object_exists(".kerveros/passphrase-check")
            .await
            .unwrap());
        let again = open_workspace(&s3, PASS).await.unwrap();
        assert_eq!(*again, *k);
        assert!(s3
            .object_exists(".kerveros/passphrase-check")
            .await
            .unwrap());
    }
);

// ---------- A21: lock identity ----------

t!(a22_rename_keeps_own_locks, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let id = a
        .upload_file(&put(&tmp(), "doc.txt", b"v1"), None)
        .await
        .unwrap();
    let p = a.checkout(&id, None).await.unwrap().path;
    std::fs::write(&p, b"edits").unwrap();
    a.update_config(Some("Alice P.".into()), None, None, None);
    assert!(matches!(
        a.list_files().await.unwrap()[0].status,
        FileStatus::LockedByYou { .. }
    ));
    let v2 = a.checkin(&id).await.unwrap();
    assert_eq!(blob(&fix.bucket, &v2).await, b"edits");
});

// ---------- A22, A23, A25: batches ----------

t!(a23_same_name_twice_in_one_batch_is_reported, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let root = tmp();
    std::fs::create_dir_all(root.join("one")).unwrap();
    std::fs::create_dir_all(root.join("two")).unwrap();
    put(&root.join("one"), "notes.txt", b"first");
    put(&root.join("two"), "notes.txt", b"second");
    put(&root, "other.txt", b"other");
    let added = a.upload_folder(&root, true, None, None).await.unwrap();
    assert_eq!(added.len(), 2);
    assert_eq!(a.list_files().await.unwrap().len(), 2);
});

t!(a25_failed_batch_commit_reports_an_error, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    a.upload_file(&put(&tmp(), "seed.txt", b"seed"), None)
        .await
        .unwrap();
    let d = tmp();
    let paths: Vec<PathBuf> = (0..3)
        .map(|i| put(&d, &format!("f{i}.txt"), format!("body {i}").as_bytes()))
        .collect();
    plant_manifest_lock(&fix.bucket).await;
    assert!(a.upload_files_batch(paths, None, None).await.is_err());
    assert_eq!(a.list_files().await.unwrap().len(), 1);
});

t!(a26_cancel_needs_no_engine_lock, fix, {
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
    let handle: CancelHandle = Arc::new(Mutex::new(None));
    let a = Arc::new(engine_at(&pa, "Alice", &tmp()).with_cancel_handle(handle.clone()));
    a.upload_file(&put(&tmp(), "seed.txt", b"seed"), None)
        .await
        .unwrap();
    let d = tmp();
    let paths: Vec<PathBuf> = (0..40)
        .map(|i| put(&d, &format!("f{i}.txt"), format!("body {i}").as_bytes()))
        .collect();
    let a2 = a.clone();
    let h = tokio::spawn(async move { a2.upload_files_batch(paths, None, None).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    cancel_batch(&handle);
    let added = h.await.unwrap().unwrap();
    assert!(added.len() < 40, "{}", added.len());
});

t!(a27_upload_file_on_a_folder_says_so, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let dir = tmp();
    put(&dir, "scan.pdf", b"x");
    let err = a.upload_file(&dir, None).await.unwrap_err().to_string();
    assert!(err.contains("folder"), "{err}");
});

// B18: "View (read-only)" saves a copy the editor cannot overwrite.
t!(b18_view_copies_are_read_only, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let id = a
        .upload_file(&put(&tmp(), "minutes.txt", b"v1"), None)
        .await
        .unwrap();
    let copy = a.download_copy(&id).await.unwrap();
    assert_eq!(std::fs::read(&copy).unwrap(), b"v1");
    assert!(
        std::fs::metadata(&copy).unwrap().permissions().readonly(),
        "the view copy is writable"
    );
    // A second View replaces the old copy instead of failing on it.
    let again = a.download_copy(&id).await.unwrap();
    assert_eq!(std::fs::read(&again).unwrap(), b"v1");
});

// Follow-up to a05d: connect pins a 1.2.0 record to the name it has then, so
// a teammate's later rename cannot point a check-in at another local file.
t!(a05f_a_1_2_0_record_is_pinned_at_connect, fix, {
    use sha2::Digest;
    let ws = tmp();
    let a = engine_at(&fix.bucket, "Alice", &ws);
    let id = a
        .upload_file(&put(&tmp(), "report.txt", b"v1"), None)
        .await
        .unwrap();
    std::fs::create_dir_all(ws.join(".checksums")).unwrap();
    std::fs::write(
        ws.join(".checksums").join(format!("{id}.sha256")),
        hex::encode(sha2::Sha256::digest(b"v1")),
    )
    .unwrap();
    let local = put(&ws, "report.txt", b"v2 edited under 1.2.0");
    let private = put(&ws, "notes.txt", b"private notes");
    let l = LockFile::new_timed(&id, "Alice", 2);
    raw(&fix.bucket)
        .put_object(
            &format!(".kerveros/locks/{id}.lock"),
            l.to_json().unwrap().into_bytes(),
            true,
        )
        .await
        .unwrap();

    assert_eq!(a.pin_legacy_records().await, 1);
    edit_manifest(&fix.bucket, |m| {
        m["files"][&id]["name"] = "notes.txt".into()
    })
    .await;

    let v2 = a.checkin(&id).await.unwrap();
    assert_eq!(blob(&fix.bucket, &v2).await, b"v2 edited under 1.2.0");
    assert!(!local.exists());
    assert_eq!(std::fs::read(&private).unwrap(), b"private notes");
});

/// The manifest revision (F1) as stored: `salt` = "KVR1" | u64 big-endian | 4 bytes.
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

async fn revision(b: &BucketConfig) -> u64 {
    let enc = raw(b).get_object(".kerveros/manifest.enc").await.unwrap();
    let v: serde_json::Value =
        serde_json::from_slice(&crypto::decrypt_data(&enc, &key()).unwrap()).unwrap();
    let salt: Vec<u8> = serde_json::from_value(v["salt"].clone()).unwrap();
    if &salt[..4] != b"KVR1" {
        return 0;
    }
    u64::from_be_bytes(salt[4..12].try_into().unwrap())
}

fn is_rollback<T: std::fmt::Debug>(r: Result<T, kerveros_lib::sync::SyncError>) -> bool {
    matches!(r, Err(e) if e.to_string().starts_with("Manifest rollback:"))
}

// F1 (audit a23): a replayed old manifest is refused, by GC and writes too,
// until the user accepts it. Accept writes the list back above the old mark,
// so teammates follow and a replay of the abandoned newer list stays refused.
t!(f1_a_replayed_manifest_is_refused, fix, {
    let ws = tmp();
    let a = engine_at(&fix.bucket, "Alice", &ws);
    let bob = engine_at(&fix.bucket, "Bob", &tmp());
    a.upload_file(&put(&tmp(), "one.txt", b"1"), None)
        .await
        .unwrap();
    let old = raw(&fix.bucket)
        .get_object(".kerveros/manifest.enc")
        .await
        .unwrap();
    a.upload_file(&put(&tmp(), "two.txt", b"2"), None)
        .await
        .unwrap();
    assert_eq!(a.list_files().await.unwrap().len(), 2);
    assert_eq!(bob.list_files().await.unwrap().len(), 2);
    let newest = raw(&fix.bucket)
        .get_object(".kerveros/manifest.enc")
        .await
        .unwrap();
    let seen = revision(&fix.bucket).await;
    raw(&fix.bucket)
        .put_object(".kerveros/manifest.enc", old.clone(), false)
        .await
        .unwrap();

    assert!(is_rollback(a.list_files().await));
    // The same stale object is refused again without the rereads.
    let started = Instant::now();
    assert!(is_rollback(a.list_files().await));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(is_rollback(a.garbage_collect().await));
    assert!(is_rollback(
        a.upload_file(&put(&tmp(), "three.txt", b"3"), None).await
    ));
    // A restarted app on this computer still refuses.
    let again = engine_at(&fix.bucket, "Alice", &ws);
    assert!(is_rollback(again.list_files().await));
    // A new install has no mark: it takes the bucket as it finds it.
    let fresh = engine_at(&fix.bucket, "Carol", &tmp());
    assert_eq!(fresh.list_files().await.unwrap().len(), 1);

    // Accept takes only the list that was refused: another old copy put in
    // after the banner showed is refused until a refresh shows it.
    edit_manifest(&fix.bucket, |_| {}).await;
    assert!(matches!(
        a.accept_current_manifest().await,
        Err(kerveros_lib::sync::SyncError::ManifestChanged)
    ));
    assert!(is_rollback(a.list_files().await));

    // The user accepts a deliberate restore: the list is written back above
    // the old mark, unchanged.
    a.accept_current_manifest().await.unwrap();
    // Y1: the start of a new epoch (the provider's seconds), above any
    // revision a teammate wrote on the abandoned list.
    let accepted = revision(&fix.bucket).await;
    assert!(seen < 1u64 << 32);
    assert_eq!(accepted & 0xffff_ffff, 0);
    assert!(
        accepted >> 32 >= now_secs() - 120,
        "epoch {}",
        accepted >> 32
    );
    assert_eq!(a.list_files().await.unwrap().len(), 1);
    assert_eq!(bob.list_files().await.unwrap().len(), 1, "teammate follows");
    a.upload_file(&put(&tmp(), "three.txt", b"3"), None)
        .await
        .unwrap();
    assert_eq!(a.list_files().await.unwrap().len(), 2);
    // The abandoned newer list is still a rollback after the accept.
    raw(&fix.bucket)
        .put_object(".kerveros/manifest.enc", newest, false)
        .await
        .unwrap();
    assert!(is_rollback(a.list_files().await));
    assert!(is_rollback(bob.list_files().await));
});

// F1: a 1.2.0 write keeps the revision, so it never reads as a rollback;
// each 2.0 write raises it by one.
t!(f1b_a_1_2_0_write_is_not_a_rollback, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let id = a
        .upload_file(&put(&tmp(), "one.txt", b"1"), None)
        .await
        .unwrap();
    let r1 = revision(&fix.bucket).await;
    assert!(r1 >= 1);
    // What a 1.2.0 client does: decrypt, change an entry, re-encrypt.
    edit_manifest(&fix.bucket, |m| {
        m["files"][&id]["name"] = "renamed.txt".into()
    })
    .await;
    assert_eq!(revision(&fix.bucket).await, r1);
    assert_eq!(a.list_files().await.unwrap()[0].name, "renamed.txt");
    a.upload_file(&put(&tmp(), "two.txt", b"2"), None)
        .await
        .unwrap();
    assert_eq!(revision(&fix.bucket).await, r1 + 1);
});

// F1/Y1: after an accept, a 1.2.0 write keeps the accepted revision, a
// replay from before the accept is still refused, and a second accept goes
// to the next epoch, above everything written after the first.
t!(f1d_accepts_stay_above_every_older_list, fix, {
    const MANIFEST: &str = ".kerveros/manifest.enc";
    let s3 = raw(&fix.bucket);
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    let id = a
        .upload_file(&put(&tmp(), "one.txt", b"1"), None)
        .await
        .unwrap();
    let old = s3.get_object(MANIFEST).await.unwrap();
    a.upload_file(&put(&tmp(), "two.txt", b"2"), None)
        .await
        .unwrap();
    let abandoned = s3.get_object(MANIFEST).await.unwrap();

    // First accept: a new epoch.
    s3.put_object(MANIFEST, old.clone(), false).await.unwrap();
    assert!(is_rollback(a.list_files().await));
    a.accept_current_manifest().await.unwrap();
    let e1 = revision(&fix.bucket).await;
    assert_eq!(e1 & 0xffff_ffff, 0);
    assert!(e1 >> 32 >= now_secs() - 120);

    // A 1.2.0 teammate writes: the revision stays, nobody sees a banner.
    edit_manifest(&fix.bucket, |m| {
        m["files"][&id]["name"] = "renamed.txt".into()
    })
    .await;
    assert_eq!(revision(&fix.bucket).await, e1);
    assert_eq!(a.list_files().await.unwrap()[0].name, "renamed.txt");

    // A replay of the list abandoned before the accept is refused.
    let current = s3.get_object(MANIFEST).await.unwrap();
    s3.put_object(MANIFEST, abandoned, false).await.unwrap();
    assert!(is_rollback(a.list_files().await));
    s3.put_object(MANIFEST, current, false).await.unwrap();
    assert_eq!(a.list_files().await.unwrap().len(), 1);

    // More work in that epoch, then a second restore and accept: a later one.
    a.upload_file(&put(&tmp(), "three.txt", b"3"), None)
        .await
        .unwrap();
    assert_eq!(revision(&fix.bucket).await, e1 + 1);
    let epoch1 = s3.get_object(MANIFEST).await.unwrap();
    s3.put_object(MANIFEST, old, false).await.unwrap();
    assert!(is_rollback(a.list_files().await));
    a.accept_current_manifest().await.unwrap();
    let e2 = revision(&fix.bucket).await;
    assert_eq!(e2 & 0xffff_ffff, 0);
    assert!(e2 > e1 + 1);
    let bob = engine_at(&fix.bucket, "Bob", &tmp());
    assert_eq!(bob.list_files().await.unwrap().len(), 1);

    // Every list of the first epoch is now older than the accepted one.
    s3.put_object(MANIFEST, epoch1, false).await.unwrap();
    assert!(is_rollback(a.list_files().await));
});

// F1: a manifest only 1.2.0 has written (no revision) is refused once a 2.0
// client has written after it.
t!(f1c_a_replayed_1_2_0_manifest_is_refused, fix, {
    let a = engine_at(&fix.bucket, "Alice", &tmp());
    a.upload_file(&put(&tmp(), "one.txt", b"1"), None)
        .await
        .unwrap();
    // The bucket as 1.2.0 left it: a random salt, so revision 0.
    edit_manifest(&fix.bucket, |m| {
        m["salt"] = serde_json::json!(vec![9u8; 16])
    })
    .await;
    let legacy = raw(&fix.bucket)
        .get_object(".kerveros/manifest.enc")
        .await
        .unwrap();
    let b = engine_at(&fix.bucket, "Bob", &tmp());
    assert_eq!(b.list_files().await.unwrap().len(), 1);
    b.upload_file(&put(&tmp(), "two.txt", b"2"), None)
        .await
        .unwrap();
    assert_eq!(revision(&fix.bucket).await, 1);
    raw(&fix.bucket)
        .put_object(".kerveros/manifest.enc", legacy, false)
        .await
        .unwrap();
    assert!(is_rollback(b.list_files().await));
});
