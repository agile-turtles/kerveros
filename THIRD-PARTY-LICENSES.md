# Third-party licenses

Kerveros is licensed under the GNU General Public License, version 3 or later
(`GPL-3.0-or-later`, see `LICENSE`). It uses the third-party Rust crates and
npm packages listed in `Cargo.lock` and `package-lock.json`, each under its own
license.

Every release bundle ships `THIRD-PARTY-NOTICES.txt` next to `LICENSE.txt`:
each crate and package the app links or bundles (the Rust standard library
included), its license, and the license files it ships. The Linux AppImage
also ships `LINUX-SYSTEM-LIBRARIES.txt`: the Ubuntu packages it carries
(WebKitGTK, GTK, GLib and more), their copyright files and the source offer
(`scripts/release/linux-notices.mjs`). To generate `THIRD-PARTY-NOTICES.txt` from a checkout:

```bash
npm ci
node scripts/release/notices.mjs THIRD-PARTY-NOTICES.txt
```

The script fails on any license outside its allow-list of licenses that can be
combined with GPL-3.0-or-later. The Geist font (`@fontsource-variable/geist`)
is under the SIL Open Font License 1.1, which allows embedding it in software:
the app embeds its font files.
