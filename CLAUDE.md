# Kerveros: encrypted file collaboration (desktop)

Tauri v2 desktop app for small teams who share sensitive files without trusting the cloud. Files and file names are encrypted on the client. The team brings its own S3-compatible bucket (Tigris, B2, AWS S3, MinIO), which sees only opaque blobs and an encrypted manifest. Atomic locks on the bucket stop two people from editing the same file. There are no accounts and no servers of ours in the data path. The license is GPL-3.0-or-later.

Backend invariants (bucket format, crypto known-answer tests, locks, checksums, atomic writes, keychain names) are in `src-tauri/CLAUDE.md`. Read it before you change the Rust side.

## Commands

```bash
npm ci                             # Node >= 22.12 (CI: 26), Rust stable, platform build tools
npm run tauri dev                  # the app with hot reload (Vite on :1420)
npm run tauri build                # bundle -> src-tauri/target/release/bundle/
npm run test                       # vitest
npx tsc --noEmit                   # typecheck (TypeScript 7)
cd src-tauri && cargo test --lib   # Rust unit tests: no Docker, no real keychain
cd src-tauri && cargo fmt --check && cargo clippy --all-targets -- -D warnings
scripts/ui-mock/shoot.sh <out-dir> # screenshots of every screen: production build, mocked IPC
node scripts/ui-mock/regress.mjs [--skip-build] [--shots] [scenario-prefix ...]
#   frontend regression scenarios in headless Chromium with the same mock
# S3 integration tests (Docker; testcontainers starts versity/versitygw):
cd src-tauri && cargo test --test sync_roundtrip --test sync_locking \
  --test sync_recovery --test sync_idempotency --test sync_safety \
  --test audit2_security --test audit2_sync
```

Never run `cargo test -- --ignored`: those tests touch the real OS keychain.

## Architecture

- `src-tauri/src/lib.rs`: app setup, tray, menu, and the `generate_handler!` list (the full IPC surface). `commands.rs`: every `#[tauri::command]`.
- `crypto.rs`: envelope encryption (XChaCha20-Poly1305, Argon2id). `s3.rs`, `sync.rs`, `manifest.rs`, `locks.rs`: the S3 client, sync engine, encrypted manifest and atomic locks. `local.rs`: every local path. `workspace.rs`: salt and passphrase check on connect. `config.rs`, `telemetry.rs` (opt-in Sentry).
- `src/`: React 19 + TypeScript 7 + Vite 8 + Tailwind 4 + Base UI. `App.tsx` routes to `BucketSetup`, `FileBrowser` and `ActivityLog`. `lib/tauri.ts` is the typed IPC layer.
- Releases: `.github/workflows/release.yml` and `scripts/release/`. A `v*` tag builds every platform, signs the updater bundles and a SHA256SUMS list with the release key (environment `release`), and creates a draft GitHub release.

## Gotchas

- **IPC casing:** command names are snake_case, but Tauri v2 matches top-level command arguments by camelCase key. A snake_case key silently arrives as `None`. `src/lib/__tests__/tauri-ipc-args.test.ts` guards it.
- **Keychain:** every keychain read can block on a macOS access prompt, so no sync Tauri command may touch the keychain. Never sandbox or block `securityd` to avoid the prompt: macOS then offers "Reset To Defaults" on the login keychain. For UI checks, use `scripts/ui-mock/`.
- Integration tests run against `versity/versitygw`. A replacement must pass conditional PUT (`If-None-Match: *` -> 412), conditional GET (`If-None-Match: <etag>` -> 304) and ListObjectsV2 pagination.
- Build-time env (`.env.example`): `KERVEROS_SENTRY_DSN` / `VITE_KERVEROS_SENTRY_DSN`. Empty disables crash reporting (the default for local builds).
- Tauri JS plugins and Rust plugins must have matching versions (`@tauri-apps/plugin-X` == `tauri-plugin-X`). Bump both sides together.

## Conventions

- Conventional commits. Every source file has an SPDX header (`GPL-3.0-or-later`; `src/components/ui/*` are MIT, from shadcn/ui).
- Fix bugs test-first. Do not widen `capabilities/default.json` or the `shell.open` scope.
