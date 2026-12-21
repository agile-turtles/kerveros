// SPDX-License-Identifier: GPL-3.0-or-later
fn main() {
    // Bake build-time env vars (empty fallback when unset, e.g. dev builds).
    // The release CI pipeline must set these GitHub secrets so that the
    // production binary embeds them.
    let sentry_dsn = std::env::var("KERVEROS_SENTRY_DSN").unwrap_or_default();
    println!("cargo:rustc-env=KERVEROS_SENTRY_DSN={}", sentry_dsn);
    println!("cargo:rerun-if-env-changed=KERVEROS_SENTRY_DSN");

    tauri_build::build()
}
