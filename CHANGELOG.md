# Changelog

All notable changes to Kerveros are documented in this file. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [2.0.0] — 2026-12-21

Kerveros is free and open source under the GNU GPL, version 3 or later. This release also fixes every defect that two full audits of the app found.

### Changed

- **Open source.** The app is under `GPL-3.0-or-later`. Every bundle carries `LICENSE.txt` and `THIRD-PARTY-NOTICES.txt`. The Linux AppImage also carries `LINUX-SYSTEM-LIBRARIES.txt`: the Ubuntu libraries it includes, their licenses and the source offer.
- **Error reports** (opt-in) carry less: no session ping at start, no host name, no breadcrumbs, and file names and paths are removed from error texts. "Turn off" stops them at once.

### Added

- **Rollback protection.** If someone puts back an older copy of the file list, Kerveros refuses it, changes nothing, and shows a banner. "Accept this file list" takes a deliberate restore; teammates then follow without a banner.
- **Edits saved during a check-in are kept.** If you save the file again while its new version uploads, the local copy stays and Edit continues it.
- **Uploading a damaged file again repairs it**, when the stored copy is missing.

### Fixed

- **Data safety:** check-in, checkout, delete, locks, the file list, garbage collection, backups and local files. Two teammates can no longer both succeed with conflicting actions (a check-in and a takeover of its lock, a delete and a checkout).
- **Teams that still run 1.2.0 on some computers:** when Kerveros 2.0 takes over a 1.2.0 computer's stalled save, no stored file copy is deleted for 24 hours, so that save cannot point a file at a deleted copy. 2.0 cannot see a stalled save that another 1.2.0 computer took over. Update every computer to 2.0.
- **Large uploads:** a batch of thousands of files commits in parts, and Cancel works while the dialog says "Preparing…".
- **Setup and Settings:** reconnecting keeps the workspace folder and lock defaults; `~` works in a typed folder; slow answers no longer show results for other values; errors are plain text.
- **File list:** long names stay on one line, "Wait & retry" follows a file a teammate saved, and the search ignores spaces at the ends.
- **Security hardening:** bucket data is treated as untrusted input (lock records, listings), the app opens only its own web pages, and backup folders and `~/.kerveros` are private to the user.

### Removed

- **Licensing.** The 14-day trial, the write lock after it, license activation and the Lemon Squeezy connection are gone. Every feature works without a key. License and trial entries from earlier versions stay in the OS keychain; the app no longer reads them. (KER-M126)

## [1.2.0] — 2026-06-12

Licensing moves to Lemon Squeezy license keys, plus a Linux keychain fix.

### Changed

- **Licensing runs through the Lemon Squeezy License API.** Activation sends the key and a device name (the computer's hostname) to Lemon Squeezy; no store API key ships in the app. The license gate reads a cached validation from the keychain and never waits on the network; a background re-validation refreshes it each time the app starts. A licensed install keeps working offline for 14 days after the last successful validation, then shows a "needs revalidation" notice while keeping every feature available. A disabled (e.g. refunded) key stops counting as licensed. (KER-M106–M110, KER-M112, KER-M113)
- **Update checks go to `https://kerveros.agileturtles.gr/latest.json`** instead of GitHub Releases, which visitors can't reach because the repository is private. 1.1.x installs still poll the old URL, so they need a manual reinstall to reach 1.2.0. (KER-M90, KER-M91)
- **New app icon:** a Cerberus mark replaces the flat "K" on every platform. (KER-M96)

### Fixed

- **Linux keychain support.** `keyring` was built without a Linux backend, so the license, trial timestamp, validation cache, and bucket passphrase silently failed to save on Linux. It now uses the Secret Service. (KER-M117)
- **Activation errors say what went wrong** for the cases you'll actually hit: activation limit reached, refunded or disabled key, no connection, or key not found. (KER-M116)

### Removed

- **Offline Ed25519 license keys.** The 1.1.x offline verification, the build-time `KERVEROS_LICENSE_PUBKEY` embed, and the `kerveros-keygen` tool are gone; keys in the old format are no longer accepted. (KER-M109, KER-M111)

## [1.1.3] — 2026-05-17

Rebrand to **kerveros.agileturtles.gr** plus a round of macOS UX fixes from a real desk-test (not a static audit).

### Changed

- **Domain rebrand.** All marketing/EULA/support URLs and email addresses now point at `kerveros.agileturtles.gr` and `kerveros@agileturtles.gr` respectively (previously `kerveros.app` / `support@kerveros.app`).
- **macOS bundle identifier** is now `gr.agileturtles.kerveros` (previously `com.kerveros.app`). Anyone already on 1.1.x will be asked to re-grant keychain access on first launch and re-paste their license; the keychain entries from the old bundle id are inaccessible to the new identity. (KER-M84)

### Added

- **Native macOS menu bar.** App/File/Edit/View/Window menus via `Menu::default`, so `Cmd+C/V/X/A/Z` work reliably inside text inputs and standard Window menu shortcuts (`Cmd+M` minimize, etc.) are honored. (KER-M84)
- **Right-click context menu on file rows.** Same actions as the "..." dropdown, but anchored at the cursor. Base UI's `ContextMenu` primitive — both menus share a single `renderRowActions` helper so they can't drift apart. (KER-M84)
- **3-state theme cycle.** Toolbar toggle now cycles Light → Dark → System (monitor icon for "follow system"). Previously locked you to light/dark with no way back to system-follow without localStorage surgery. (KER-M84)
- **"Enter license key" entry point in Settings → License** for trial and expired states. Previously the only entry was the trial banner that appears in the last 5 days. (KER-M83)

### Fixed

- **Red X close button on macOS now hides the window.** Previously, `FileBrowser.tsx` registered an `async onCloseRequested` handler that called `await window.confirm(...)`; `preventDefault()` lands too late for an async close-handler in Tauri v2, so the click did effectively nothing while Cmd+Q quit cleanly. Moved the close policy to Rust (`on_window_event` → `prevent_close` + `hide`), removed the racing JS handler entirely. Cmd+W now hides too; the tray icon and Cmd+Q still quit. (KER-M84)
- **Dock-icon click reopens the window** after it's been hidden. Wired `RunEvent::Reopen` (macOS-specific). (KER-M84)
- **License activation now tolerates copy/paste mangling.** Both the Rust verifier (`license::verify_license_with_pubkey`) and the `LicenseGate` paste handler filter the input to the base64url alphabet plus dot before parsing. NBSP, soft hyphens, en-dashes auto-substituted by chat clients, and word-wrap line breaks no longer surface as "malformed license key". (KER-M85)
- **Settings → License panel reflects activation/deactivation live.** Previously `SettingsExtras` fetched license state only on mount, so activating from the embedded "Enter license key" button left the panel showing "Free trial" until the modal was closed and reopened. License state now flows from App → FileBrowser → SettingsExtras as a prop. (KER-M85)
- **Deactivate confirmation is a proper dialog** instead of `window.confirm`. Clipboard-copy fallback is a toast instead of `window.alert`. (KER-M84)
- **More S3 / keychain errors map to user-friendly text** via `friendly_error`: `AccessDenied`, `SlowDown`/throttling, keychain-locked. (KER-M84)

## [1.1.2] — 2026-05-17

Emergency hotfix — 1.1.1 macOS bundle rendered to a blank screen on launch.

### Fixed

- **Production bundle no longer renders blank on macOS.** vite.config.ts's `manualChunks` matched `id.includes("/react")` loosely, sweeping `@tanstack/react-virtual` (and other react-ecosystem libs) into `vendor-react`. Those libs depend on code in `vendor-ui`, while `vendor-ui` depended on React in `vendor-react` — a circular chunk dependency. At runtime the import-init order is unresolvable, React was undefined when `createRoot` ran, and nothing rendered. Drop the broken React/UI splits and keep only the safe chunks (`vendor-sentry`, `vendor-tauri`). Single index chunk is fine for a desktop bundle — no HTTP caching to optimize for. (KER-M82)

## [1.1.1] — 2026-05-16

Round-3 audit pass: real distributed-correctness, audit-attribution, and stale-closure bugs caught by a fresh review of the v1.1.0 surface. CI tuned for minimum minutes.

### Fixed

- **Manifest S3 lock release-token verification.** `release_manifest_s3_lock` did an unconditional delete. If a teammate stole our lock during the async work (stale-lock recovery edge), release deleted *their* lock, letting a third client race in. Acquire now returns a UUID token; release reads-then-deletes only when our token still matches. All 5 call sites updated (upload_file, batch, checkin, delete_file, move_file). (KER-M79)
- **Teammate metadata stomp on identical-content same-id upload.** When `fresh_by_checksum` returned `existing_id == our file_id` (teammate uploaded identical bytes between snapshot and commit), the code fell through to `add_file` and silently overwrote their `uploaded_by`/`uploaded_at`/`version`. Now skips the commit with their entry name. (KER-M79)
- **Intra-batch `SkippedDuplicate` `existing_name` was self-referential.** Tracking winning names in a HashMap so the UI shows "duplicate of foo.pdf" instead of "duplicate of itself". (KER-M79)
- **Manifest-lock verify now retries transient Operation errors.** Previously only NotFound was retried; a transient 5xx on read-back would propagate as acquire-Err and leave the lock stranded. (KER-M79)
- **Intra-batch dedupe for identical-content files.** Two paths in one batch with identical bytes both committed under the same content-addressed id — manifest was correct but `added.len()` over-reported and the UI showed "Uploaded: 2" instead of "Uploaded: 1, Duplicate: 1". Caught by the MinIO integration test that the v1.1.0 Test workflow run flagged. (KER-M77)
- **handleCheckin reachable from OS tray post-unmount.** The tray "Check in: <name>" menu fires regardless of React mount state. Added entry/post-await guards to avoid setState/IPC on dead instances. (KER-M80)
- **Keyboard shortcut handler used stale handler references.** ⌘U could upload to the wrong folder if the user navigated during a refresh — handlers were captured at last re-register. Now routes through a latest-handler ref. (KER-M80)
- **`parse_lock_holder` regex anchored on the wrong message format.** The old `[^()]+?` class also truncated display names containing parens ("Alice (Acme)" → "Alice"). Anchored to the actual backend formats ("... since <date>", "... (race condition)") and preserves parens-in-names. (KER-M80)
- **BatchProgress dialog could become uncloseable.** `finished` required the final `upload_progress` event, which a cancelled batch never emits. Now `!active && (progress || outcomes)` is enough. (KER-M80)
- **`refresh()` spurious error toasts after first load.** `useCallback` with `[]` deps froze `isFirstLoad = true` at the initial render. Every periodic refresh failure fired an error toast, contradicting the documented silent-failure intent. Mirror to a ref. (KER-M80)
- **CI workflow file rejected by the parser pre-1.1.0.** `secrets` context isn't allowed in step-level `if:`; hoisted to a job-level env mirror. (KER-M76)
- **macOS bundler `security import: parameters not valid`.** Empty `APPLE_CERTIFICATE` secret was triggering an unconditional keychain import. Split the build step into signed-macOS (only fires when secret is present) and unsigned (everything else). (KER-M74)
- **Workflow Tauri version mismatch.** `tauri build` enforces major.minor alignment between the Rust crate and `@tauri-apps/api`. Bumped Rust pins to 2.11 / plugin-fs 2.5. (KER-M73)

### Changed

- **CI tuned for minimum minutes** (KER-M78):
  - `concurrency.cancel-in-progress` on both Test and Release — superseded runs cancel immediately instead of stacking.
  - `paths-ignore` on Test for `**.md`, `docs/`, `marketing/`, `LICENSE`, `EULA.md`, `.gitignore` — doc-only commits skip CI entirely.
  - Test workflow runs cargo in dev profile (not `--release`) — ~3-5× faster compile, no correctness change.
  - 30-minute MinIO integration suite runs only on pushes to main, not on PRs. PRs get unit tests only.
  - Unit + integration jobs share a rust-cache key — second job warms from the first's target dir.
- **`unmountedRef` now resets on mount.** The M65 pattern only flipped to true on cleanup; React StrictMode double-mount and Vite HMR remounts left the ref permanently true. Edit/View/Checkin all silently no-op'd in dev. Caught by manual smoke test. (KER-M71)
- **`AppState.engine` reverted to camelCase IPC keys at the Tauri boundary.** Tauri v2's IPC wire format is camelCase by default; the M54 snake_case "fix" broke every fileId-taking command. The CLAUDE.md "snake_case at the network/jsapi layer" mandate applies to actual HTTP APIs, not Tauri local IPC. (KER-M70)
- **Settings dialog now scrollable.** DialogContent had no max-height; the body extended past the viewport on small windows. Now `max-h-[85vh] flex flex-col overflow-hidden` with the inner content `flex-1 overflow-y-auto`. (KER-M70)

## [1.1.0] — 2026-05-10

Monetization track + two-round audit pass. Every check-in/check-out path now collision-safe, cancel-responsive, and idempotent under concurrent client load.

### Fixed (audit pass)

- Idempotent batch uploads now safe under content-id collisions: `unique_file_id_for` walks the salt space when truncated SHA-256 collides with an unrelated entry. Previously a 48-bit truncation collision would silently overwrite a different file's manifest entry. (KER-M50)
- AppState now uses `RwLock` instead of `Mutex` so reads run concurrently with in-flight uploads. The cancel button used to be a no-op for the duration of a batch because both held the same outer mutex. (KER-M51)
- Manifest S3 lock now embeds a per-acquire UUID token and verifies its own write won the race. The previous stale-lock recovery branch could let two clients both believe they held the lock and silently drop a manifest entry. (KER-M52, KER-M64)
- Audit log CSV export now uses bounded concurrency (8) instead of N+1 serial fetches, shows progress, and surfaces skipped files as proper rows with `__warning__` in the file_id column. (KER-M53, KER-M65)
- CSV-injection guard: any field starting with `= + - @ \t \r` is prefixed with a single quote so a maliciously-named file cannot execute as a formula when the audit log is opened in Excel/LibreOffice. (KER-M48)
- 5 Tauri `listen()` registration sites now use the cancelled-flag + settled-unlisten pattern with `.catch()` on rejections; previously a fast unmount could leak listeners that fired into dead components, and a listen rejection on startup disappeared silently. (KER-M49, KER-M59, KER-M63)
- `BatchProgress` dialog and `FileBrowser` no longer both fire on `upload_progress` events — the toast suppresses while the dialog is open. (KER-M63)
- Garbage collection now skips blobs without a `LastModified` timestamp instead of treating them as old; on S3-compatible providers that omit the field, the previous behavior would delete a freshly-uploaded blob whose manifest commit was about to land. Includes a 5-minute grace window for blobs in mid-upload. (KER-M55, KER-M62)
- Per-batch cancel flag so `cancel_upload` only stops the batch the user was watching. Previously concurrent batches shared a single AtomicBool. (KER-M62)
- Streaming SHA-256 with a real byte-count cap inside the read loop replaces `tokio::fs::read` for local-modification detection. Prevents OOM on a multi-GB file dropped into the workspace dir, including the case where the file grows during the hash. (KER-M55, KER-M64)
- `backup_all` skips blobs exceeding 2× MAX_FILE_SIZE before decryption to prevent OOM on corrupt or out-of-spec blobs. (KER-M55)
- Manifest lock verification retries up to 3× on `NotFound` to absorb the read-after-write consistency window on multi-node S3 backends. (KER-M64)
- Watchdog notification keys are now pruned when the underlying lock is released, so localStorage doesn't grow unboundedly across long sessions. (KER-M57)
- "Connection lost" banner now correctly re-renders on the third sync failure (was reading a ref that doesn't trigger paints). (KER-M58)
- `handleDeleteConfirm` pins the file_id at entry instead of relying on closure-captured state; failure path no longer leaves dialog state half-cleared. (KER-M58)
- `wait_for_unlock` aborts on component unmount; `handleCheckout` guards setState/IPC at entry, post-await, and catch-block entry. (KER-M57, KER-M65)
- `sendNotification` is now awaited and only marks-as-notified on success; OS suppression or permission revocation no longer permanently silences future warnings. (KER-M65)
- `sort_files` NaN-safe on malformed `uploaded_at` timestamps. (KER-M60)
- HIBP `parseInt` NaN-safe; malformed response surfaces as null ("unknown") instead of silently masking a breach. (KER-M60)
- `Intl` formatters now cache per-locale rather than as a one-time singleton — late `navigator.language` resolution no longer locks the session to "en". (KER-M60)

### Added (audit pass)
- `unique_file_id_for(master_key, plaintext, checksum, manifest)` — content-id collision resolver with 4 unit tests. (KER-M50)
- `S3Client::list_objects_with_last_modified` — used by GC to skip mid-upload blobs. (KER-M55)
- 33+ new unit tests across the sync layer, CSV escape, lock watchdog, and intl-time.

### Added (monetization track)
- Proprietary EULA (`EULA.md`) replacing the previous MIT license; `THIRD-PARTY-LICENSES.md` enumerates open-source attributions.
- `tauri-plugin-updater` integration with GitHub Releases as the manifest host. Silent background check on launch + every 24 hours, non-intrusive install toast with snooze.
- `tauri-plugin-process` for the post-update relaunch flow.
- Opt-in Sentry crash reporting. First-launch consent dialog; toggle persisted to a per-platform config file so Sentry initializes before the Tauri runtime.
- Offline license-key system using Ed25519 signatures. License keys mint via the standalone `kerveros-keygen` CLI and verify against an embedded public key — no license server.
- 14-day free trial timestamp stored in the OS keychain so wiping local config does not reset the trial.
- Trial banner UI shows when ≤5 days remain; expired-state shows a polite message and unblocks read-only access while gating writes.
- License activation modal with paste-to-activate UX. Friendly error mapping for malformed / invalid / tampered keys.
- Onboarding wizard: storage-provider quick-pick (Tigris recommended, Backblaze B2, AWS S3, MinIO, custom) with auto-fill of endpoint and region. Free-tier copy and signup links inline.
- Granular connection-test error mapping: bucket-missing, credentials-invalid, DNS, timeout, TLS each get a specific friendly message instead of a raw S3 SDK error.
- Marketing site mockup at `marketing/`: hero, features, pricing, FAQ, EULA / Privacy / Refund pages, Lemon Squeezy buy-button wiring.
- MinIO-backed integration tests for the sync engine: round-trip, lock contention, manifest corruption, wrong-passphrase. Run on a separate Linux CI workflow.
- End-to-end license-roundtrip tests covering signature verification, tamper detection, and malformed-key rejection.

### Changed
- README reframed for paid commercial product; download links now point at https://kerveros.app.
- Design doc constraint "Open source" updated to "Paid commercial product, proprietary license".
- CI release workflow now signs Apple bundles (notarization), Windows artifacts (Azure Trusted Signing), and produces signed updater bundles. Per-platform `--bundles` arg includes `updater`.
- Passphrase strength scoring extracted from `BucketSetup.tsx` into the shared `src/lib/passphrase.ts` for reuse.
- Network/JSAPI layer is now strictly snake_case at the Tauri IPC boundary (`file_path`, `file_id`, `lock_type`, `new_folder`, …). Wrapper function names stay camelCase per JS convention. (KER-M54)
- `BatchResult::Commit` payload is boxed to avoid 216-byte enum slots in 10k-file batch Vec allocations. (KER-M66)
- Read-only IPC paths (`download_copy_file`, `backup_all`, `get_file_history`) explicitly stay free for trial-expired users — documented next to `require_write_allowed` so the choice can't get silently flipped. (KER-M56)
- Project-wide prettier and rustfmt pass to close long-standing style drift. (KER-M67, KER-M68)

### Removed
- The `LICENSE` file's MIT body. Replaced with a proprietary header pointing at `EULA.md`.

## [1.0.0] — 2026-03-15

Initial release.

### Added
- Local-first encrypted file collaboration via S3-compatible storage.
- Tauri v2 desktop app, cross-platform (macOS universal, Windows x64, Linux x64).
- XChaCha20-Poly1305 + Argon2id envelope encryption.
- Lock-based coordination via S3 `If-None-Match: *` conditional puts; lock-history audit trail.
- Manifest-based file registry with ETag caching.
- 12 file-type icon categories, virtual scrolling for ≤20k files, drag-and-drop upload.
- Backup-all command writes decrypted copies of every file to a chosen folder.
- Atomic file writes (write-temp-then-rename) for crash safety.
- S3 retry with exponential backoff (3 attempts, 100ms → 400ms).
- Invite-code (`kerv:` prefix) export/import for team onboarding.
- 3-step onboarding wizard with connection test.
- Warm OKLCH theme, dark-mode toggle.
- Keyboard shortcuts: ⌘K (palette), ⌘R (refresh), Esc (cancel).
- About dialog, friendly error messages, polished empty states, ARIA labels.
- CSP, master-key zeroize on disconnect, locked-file delete guard, folder-name validation hardening.
- Multi-platform release CI (`release.yml`) on tag push.
