# Contributing to Kerveros

Thank you for your interest. Kerveros protects files that people cannot afford to lose or leak, so changes need tests and care.

## Before you start

- For a bug, open an issue with the steps to reproduce it, the version (About dialog) and your operating system.
- For a larger change, open an issue first, so that we can agree on the approach.

## Rules for changes

- **The bucket format is fixed.** Clients of earlier versions share buckets with new ones. Read [`src-tauri/CLAUDE.md`](src-tauri/CLAUDE.md) before you touch `crypto.rs`, `manifest.rs`, `sync.rs`, `locks.rs` or `workspace.rs`. A change that older clients cannot read needs a migration plan in the issue first.
- **Never change the crypto known-answer vectors** (`crypto::tests::known_answer_*`). If a dependency update breaks them, the update is wrong.
- **Fix a bug test-first.** Add a test that fails without the fix. S3 behaviour goes in `src-tauri/tests/`, and UI behaviour in `src/**/__tests__/` or `scripts/ui-mock/regress.mjs`.
- **IPC arguments are camelCase.** Tauri v2 matches top-level command arguments by camelCase key. `src/lib/__tests__/tauri-ipc-args.test.ts` checks this.
- **Keep the permissions narrow.** Do not widen `src-tauri/capabilities/default.json` or the `shell.open` scope in `tauri.conf.json`.
- Every source file starts with an SPDX header: `// SPDX-License-Identifier: GPL-3.0-or-later`.

## Checks

Run these before you open a pull request:

```bash
npx tsc --noEmit && npm run test
cd src-tauri && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test --lib
```

If you change the sync engine or the S3 client, also run the integration tests (they need Docker):

```bash
cd src-tauri && cargo test --test sync_roundtrip --test sync_locking \
  --test sync_recovery --test sync_idempotency --test sync_safety
```

If you change the UI, run `node scripts/ui-mock/regress.mjs` (it needs `npm i -g @playwright/cli`). Look at the screens with `scripts/ui-mock/shoot.sh <out-dir>`.

## License

By contributing, you agree that your contribution is licensed under the GNU GPL-3.0-or-later, the license of this project.
