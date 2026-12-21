# Kerveros

**Encrypted file collaboration that doesn't trust the cloud.**

Kerveros is a desktop app for small teams who share sensitive files (medical, legal, financial) without handing the contents to a storage provider. Files and file names are encrypted on your machine before they leave it. The team brings its own S3-compatible bucket, and the storage host cannot read the files or their names (see the threat model below). Locks on the bucket stop two people from editing the same file at once. There are no accounts and no servers run by us.

Download for macOS, Windows and Linux: **https://kerveros.agileturtles.gr/download.html**

## Features

- **Client-side encryption.** XChaCha20-Poly1305, with a master key derived from the team passphrase by Argon2id. The file list (the manifest), including every file name, is encrypted too.
- **Bring your own bucket.** Tigris, Backblaze B2, AWS S3, MinIO, or any S3-compatible storage.
- **Edit locks.** A check-out takes an atomic lock on the bucket (`If-None-Match: *`). A teammate cannot overwrite your work, and each file keeps a history of who locked it and when.
- **Local-first.** Checked-out files stay editable offline. Check them in when you are back online.
- **Signed updates.** The app installs an update only when its minisign signature matches the release key built into the app.

## Threat model

Kerveros protects the **contents and names** of your files from the storage provider, and from anyone else who can read the bucket but does not know the passphrase.

The provider **can see**:

- the number of files, their encrypted sizes, and when they change;
- lock records and lock history, which are plain JSON: the display names your team chose, the times, and the reason given for a forced unlock;
- the bucket's access log: IP addresses and request times.

Someone with **write access** to the bucket but no passphrase cannot read or forge files: every blob is authenticated, and the app checks each file against the checksum in the encrypted manifest. They can delete objects or put back an older copy of the manifest. Kerveros refuses an older manifest than one it has already seen (rollback protection) and shows a banner instead of changing anything. They can also edit lock records, so treat the lock history as a record for your team, not as proof.

The team **shares one passphrase**. Everyone who knows it can read and change every file. There is no per-user access control and no way to revoke one person. To remove someone, move the files to a new bucket with a new passphrase. If the passphrase is lost, the files cannot be recovered.

Kerveros does not protect against malware on a team member's computer, or against a teammate who misuses the passphrase.

The on-bucket format and its rules are in [`src-tauri/CLAUDE.md`](src-tauri/CLAUDE.md).

## Building from source

### Prerequisites

- [Node.js](https://nodejs.org/) 22.12 or later (CI uses 26)
- [Rust](https://rustup.rs/) stable
- Platform build tools: Xcode Command Line Tools on macOS, Visual Studio Build Tools on Windows, and on Linux `libwebkit2gtk-4.1-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `libssl-dev` and `build-essential`

### Build

```bash
git clone https://github.com/agile-turtles/kerveros.git
cd kerveros
npm ci
npm run tauri build
```

The app lands in `src-tauri/target/release/bundle/`. A build from source is not signed for updates: the updater only accepts releases signed with the project's release key.

### Develop and test

```bash
npm run tauri dev                  # the app with hot reload
npm run test                       # vitest
npx tsc --noEmit                   # typecheck
cd src-tauri && cargo test --lib   # Rust unit tests
```

The S3 integration tests need Docker (they start [versitygw](https://github.com/versity/versitygw)):

```bash
cd src-tauri && cargo test --test sync_roundtrip --test sync_locking \
  --test sync_recovery --test sync_idempotency --test sync_safety \
  --test audit2_security --test audit2_sync
```

See [`CONTRIBUTING.md`](CONTRIBUTING.md) before you send a change.

## Architecture

- **Tauri v2:** a Rust backend (`src-tauri/src/`) and a React 19 + TypeScript frontend (`src/`).
- **Envelope encryption:** each file gets a random key, wrapped with the master key.
- **One encrypted manifest** holds the file list. Every write to it is conditional (`If-Match`), so two clients never overwrite each other's changes.
- **Atomic locks** use conditional `PutObject` (`If-None-Match: *`).

## License

Kerveros is free software under the GNU General Public License, version 3 or later (`GPL-3.0-or-later`, see [`LICENSE`](LICENSE)). Third-party components keep their own licenses: see [`THIRD-PARTY-LICENSES.md`](THIRD-PARTY-LICENSES.md).

## Bugs

Open an issue on GitHub.
