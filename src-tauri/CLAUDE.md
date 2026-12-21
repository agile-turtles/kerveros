# src-tauri — Rust backend invariants

Read with the root `CLAUDE.md`. These rules protect data that already lives in
users' buckets and keychains: break one and existing workspaces stop opening.

## On-bucket format (never change without a migration)

- Bucket layout under `.kerveros/`: `salt` (16 random bytes, written once with
  `If-None-Match: *`), `manifest.enc`, `manifest.lock`, `files/<id>`,
  `locks/<id>.lock`, `lock-history/<id>.jsonl`, `passphrase-check`,
  `.connection-test-<uuid>`, `.clock-probe-<uuid>` (probes, one key per
  call so teammates' probes never delete each other's; 1.2.0 used the plain
  names), `legacy-lock-takeover` (empty; its provider time says when a 2.0
  client last took over a 1.2.0 `manifest.lock`).
- `crypto.rs`: master key = Argon2id(passphrase, salt), m=65536 KiB, t=3, p=1,
  32-byte output, v0x13. Blobs: `encrypt_data` = `[nonce 24][ct+tag]`;
  `encrypt_file` = `[wrapped key 72 = nonce 24 + ct 32 + tag 16][nonce 24][ct+tag]`,
  XChaCha20-Poly1305 throughout, a fresh random file key per file.
- `crypto::tests::known_answer_*` pin the derived key and two recorded
  ciphertexts from the original stack. **If a dependency bump breaks them, the
  bump is wrong; never re-record the vectors.**
- File ids are 12 lowercase hex chars. An upload's id is content-addressed:
  the first 12 hex chars of `sha256(master_key ‖ plaintext [‖ collision byte
  if ≠ 0])`, so a re-run upload adds nothing. A check-in writes the new version
  under a new **random** id and switches the manifest entry in one write (the
  old blob is deleted after that), so an interrupted check-in never damages
  the current version. 1.2.0 clients read the new ids normally. Ids from the
  bucket are checked (`local::check_file_id`) before any use as a key or path.
  Manifest entries carry `checksum_sha256` of the plaintext.
- Manifest revision (rollback protection): the manifest's `salt` field (16
  bytes nothing reads; 1.2.0 keeps it on every write) carries `"KVR1"` + a
  u64 big-endian revision (`Manifest::revision`). Every 2.0 write raises it
  by one inside `commit_locked`; a 1.2.0 write keeps it; a salt without the
  marker is revision 0. Each computer keeps the highest revision it saw in
  `~/.kerveros/.manifest-revision.json` (`SyncConfig::state_dir`, not the
  chosen workspace folder, which a sync tool can roll back; a 1.2.0 config's
  workspace is `~/.kerveros` itself, and the dot name keeps checkouts off
  the file), per key id (a hash of the master key, so a recreated workspace
  starts over). A lower revision is read
  again three times (0.5 s, 1 s, 2 s; Tigris is only eventually consistent
  between regions), then refused with `Manifest rollback:`; nothing is cached,
  so each fetch checks again (the same refused ETag fails at once). The
  banner's "Accept this file list" (`accept_current_manifest`) writes the
  current list back unchanged at the start of a new epoch
  (`Manifest::next_epoch`: the high 32 bits are the provider's Unix seconds,
  or the old epoch + 1 when that is higher), above any revision a teammate
  wrote on the abandoned list: teammates follow without a banner, and a
  replay of any list from before the accept stays refused, also after a
  second accept on a computer that never saw the first.
  A new workspace folder keeps the mark; a new install (or a damaged marks
  file, which is logged) starts with no mark and trusts what it finds first. Connect never fails on a rollback (`open_workspace` reads
  the manifest raw; `pin_legacy_records` skips on error), so the banner is
  always reachable.
- Lock files may carry `owner_id` (the install id from `config.json`); a lock
  is yours by `owner_id` when present, else by display name (1.2.0 locks).
  1.2.0 ignores the field.
- Randomness comes straight from the OS (`crypto::fill_random` =
  `UnwrapErr(SysRng)`, rand 0.10). Don't switch to a userspace PRNG.

## Consistency rules

- Locks and the manifest lock rely on conditional `PutObject`
  `If-None-Match: *` (412 → `S3Error::Conflict`). On a 412, read the object
  back: equal bytes mean our own retried write landed. An existing lock (own
  or expired) is replaced only with `If-Match: <etag>`, and a takeover of an
  expired lock goes into the history.
- Every manifest write is conditional (`If-Match` on the ETag read, or
  `If-None-Match` for a new manifest) inside `commit_locked`, which re-reads
  and re-applies the change on a 412. Blob deletes and the pre-commit blob
  checks run under `with_manifest_lock`, so a delete never removes a blob a
  concurrent commit needs. `manifest.lock` (UUID token, released only while
  the token matches) stays for 1.2.0 clients; it is stale after 30 s by the
  provider's clock (`S3Client::server_now`), never the local clock. 1.2.0
  judges it by `locked_at` on its own clock, so 2.0 sets `locked_at` at each
  attempt; `"v": 2` marks a 2.0 lock body. A stale 1.2.0 lock can belong to
  a client that later saves the list it read, unconditionally, and that list
  can point at a deleted blob. So a 2.0 client writes `legacy-lock-takeover`
  before it takes one over, and for 24 h after that (provider time) no
  client deletes a blob (`blob_deletes_allowed`); GC removes them later.
  Limit: a 1.2.0 client that takes over another 1.2.0 client's lock writes
  no marker, so 2.0 cannot protect that case. Mixed teams must update.
- Check-in renews an expired own lock before the upload and checks the lock
  again under the manifest lock. It deletes the local copy only when it
  still holds what was read (also when nothing changed); a copy saved again
  meanwhile stays, with its record (`CheckinResult::kept_edits`).
  Delete holds the file lock (a live own lock stays as it is, else
  `acquire_file_lock`) for the whole delete and releases only its own lock.
  Batches commit in chunks of 128 files, each chunk's blob check under the
  manifest lock.
- `test_connection` probes whether the provider enforces `If-None-Match` and
  `If-Match`; when it does not, `put_object_cond` emulates them with a HEAD
  (racy) and the UI shows a warning.
- A missing `manifest.enc` over existing blobs is an error, never a new
  empty manifest (GC would delete everything). GC runs under the manifest
  lock and deletes only unreferenced blobs older than 24 h by provider time.
- `workspace::open_workspace` never writes a new salt on a bucket that holds
  data, and writes a missing passphrase check only after the manifest proves
  the passphrase.
- Manifest refresh uses conditional GET (`If-None-Match: <etag>` → 304).
- After decrypting, check the payload against the manifest checksum: AEAD
  alone can't catch two valid blobs swapped in the bucket.
- Local writes (downloaded files, `~/.kerveros/config.json`) go through temp
  file + fsync + rename (`config.rs`, `local::atomic_write`), created 0600.
  Folders the app creates are 0700.
- Local paths come only from `local.rs`: bucket names map to safe local names
  (`local_name`), a checkout never replaces an existing file
  (`pick_free_path`), and check-in, Discard and modified checks use the path
  stored in the checkout record (`<workspace>/.checksums/<id>.json`), never a
  path built from the manifest. A local file whose hash differs from its
  record is never overwritten; only Discard deletes it. A 1.2.0 record
  (`<id>.sha256`, path from the manifest name) is pinned to a JSON record on
  connect (`pin_legacy_records`), and Discard keeps a changed file behind it.
- Truncate user strings on char boundaries (Greek and emoji names panicked on
  byte slicing).
- Bucket data is untrusted input, locks included (plain JSON, writable
  without the passphrase): lock records are read with a 64 KiB cap
  (`MAX_LOCK_OBJECT`) and parsed as they arrive; a truncated listing page
  must carry a continuation token not seen before; `LockFile::new_timed`
  clamps the TTL to 1..=168 h.
- A workspace folder the user types goes through
  `local::resolve_workspace_dir` (`~` expands; a relative path is refused).
  `reveal_file` shows only an existing file inside the workspace
  (`local::check_reveal_path`). Backup folders are 0700, and every config
  save sets `~/.kerveros` to 0700 (1.2.0 made it 0755).
- The fs capability has no `**` scope; save-dialog paths are granted at
  runtime. Don't widen `capabilities/default.json`.

## Keychain (keyring 4, default `v1` feature)

- "Forget on this computer" (`disconnect` with `forget`) deletes the
  passphrase first, then blanks `config.json` except `install_id`; on a
  failure nothing changes. A blank config counts as "no saved config".

- Service `kerveros`, one account per bucket name (the team passphrase).
  Versions up to 1.2.0 also left `kerveros_trial_start`,
  `kerveros_license_key` and `kerveros_license_validation` there. Nothing reads
  them now. Don't add a cleanup: touching them can pop a keychain prompt.
  keyring 4 reads items written by keyring 3 (same macOS
  service/account, Linux service+username, Windows `user.service`); keep
  these names stable.
- Every keychain read can block on a macOS access prompt (any rebuilt or
  differently signed binary reading existing items) for as long as the user
  leaves it open. So **no keychain access on the main thread**: no sync Tauri
  command may touch the keychain.
- No timeout yet: auto-connect's passphrase read (`config::load_passphrase`
  via the async `load_saved_passphrase`). It runs on a worker thread, so the
  window renders, but it shows "Connecting..." until the prompt is answered.
- **Never block `securityd` (sandbox-exec, etc.) to dodge the prompt.** macOS
  then shows "Keychain Not Found … Reset To Defaults", and that button would
  wipe the user's login keychain. For UI checks, use
  `scripts/ui-mock/shoot.sh` instead.

## Tests

- `cargo test --lib`: unit tests (crypto KATs, manifest, locks, sync helpers).
  They never touch the real keychain.
- `tests/sync_*.rs` + `tests/common/mod.rs`: integration tests through
  testcontainers against `versity/versitygw` (POSIX backend). Docker must be
  running. `tests/integration_test.rs` only runs against a real bucket when
  `S3_TEST_ENDPOINT` is set.
- Lint gate: `cargo fmt --check && cargo clippy --all-targets -- -D warnings`
  (CI doesn't run clippy, so run it locally).

## Dependency notes (2026-10-02 upgrade)

- sentry 0.49 `ClientOptions` is `#[non_exhaustive]`, so use the builder.
- aws-sdk-s3 sends flexible checksums by default. The versitygw tests cover
  it, but if a provider (B2, Tigris, …) starts rejecting uploads after an SDK
  bump, check `request_checksum_calculation` first.
