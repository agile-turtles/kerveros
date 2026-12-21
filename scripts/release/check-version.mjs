#!/usr/bin/env node
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Release gate: every version field must equal the tag.
//
// Usage: node scripts/release/check-version.mjs v2.0.0

import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = fileURLToPath(new URL("../..", import.meta.url));

function cargoPackageVersion(toml, name) {
  // The `version` of the [[package]] (Cargo.lock) or [package] (Cargo.toml)
  // block named `name`.
  for (const block of toml.split(/^(?=\[)/m)) {
    const header = block.split("\n", 1)[0].trim();
    if (header !== "[package]" && header !== "[[package]]") continue;
    if (!block.includes(`\nname = "${name}"\n`)) continue;
    return block.match(/^version = "([^"]+)"$/m)?.[1] ?? null;
  }
  return null;
}

/** Every version field in the repo, by where it lives. */
export function versionFields(root = ROOT) {
  const read = (p) => readFileSync(path.join(root, p), "utf8");
  const pkg = JSON.parse(read("package.json"));
  const lock = JSON.parse(read("package-lock.json"));
  return {
    "package.json": pkg.version,
    "package-lock.json": lock.version,
    'package-lock.json packages[""]': lock.packages?.[""]?.version,
    "src-tauri/Cargo.toml": cargoPackageVersion(
      read("src-tauri/Cargo.toml"),
      "kerveros",
    ),
    "src-tauri/Cargo.lock": cargoPackageVersion(
      read("src-tauri/Cargo.lock"),
      "kerveros",
    ),
    "src-tauri/tauri.conf.json": JSON.parse(read("src-tauri/tauri.conf.json"))
      .version,
  };
}

/** Throws unless `tag` is vX.Y.Z and every field equals X.Y.Z. Returns X.Y.Z. */
export function checkVersions(tag, fields) {
  const m = /^v(\d+\.\d+\.\d+)$/.exec(tag ?? "");
  if (!m) throw new Error(`tag must look like v1.2.3; got: ${tag}`);
  const wrong = Object.entries(fields).filter(([, v]) => v !== m[1]);
  if (wrong.length) {
    throw new Error(
      `version fields differ from ${tag}:\n${wrong.map(([k, v]) => `  ${k}: ${v}`).join("\n")}`,
    );
  }
  return m[1];
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  try {
    console.log(
      `ok: every version field is ${checkVersions(process.argv[2], versionFields())}`,
    );
  } catch (e) {
    console.error(e.message);
    process.exit(1);
  }
}
