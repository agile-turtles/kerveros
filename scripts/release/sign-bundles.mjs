#!/usr/bin/env node
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Sign the release bundles with the updater key, then write and sign the
// SHA-256 sums. Runs in the release workflow's sign job, which holds the key
// and runs no build code. Every signature is bound to the version and checked
// against the pinned release key id before the job publishes anything.
//
// Usage: TAURI_SIGNING_PRIVATE_KEY=... [TAURI_SIGNING_PRIVATE_KEY_PASSWORD=...] \
//          node scripts/release/sign-bundles.mjs <dir> <version>

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { bundleFiles, sumsName } from "./bundles.mjs";
import {
  RELEASE_PUBKEY,
  confPubkey,
  verifyUpdaterSig,
} from "./verify-updater-sig.mjs";

const ROOT = fileURLToPath(new URL("../..", import.meta.url));
const TAURI = path.join(
  ROOT,
  "node_modules",
  ".bin",
  process.platform === "win32" ? "tauri.cmd" : "tauri",
);

function sign(file, version) {
  rmSync(`${file}.sig`, { force: true });
  execFileSync(TAURI, ["signer", "sign", "--app-version", version, file], {
    stdio: ["ignore", "ignore", "inherit"],
    env: {
      ...process.env,
      TAURI_SIGNING_PRIVATE_KEY_PASSWORD:
        process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD ?? "",
    },
  });
  verifyUpdaterSig(
    readFileSync(file),
    readFileSync(`${file}.sig`, "utf8"),
    confPubkey(),
    {
      key: RELEASE_PUBKEY,
      version,
    },
  );
  console.log(`signed: ${path.basename(file)}`);
}

export function sha256Sums(dir, names) {
  return names
    .map(
      (name) =>
        `${createHash("sha256")
          .update(readFileSync(path.join(dir, name)))
          .digest("hex")}  ${name}`,
    )
    .join("\n")
    .concat("\n");
}

function main([dir, version]) {
  if (!dir || !/^\d+\.\d+\.\d+$/.test(version ?? "")) {
    console.error("usage: sign-bundles.mjs <dir> <version>");
    process.exit(2);
  }
  if (!process.env.TAURI_SIGNING_PRIVATE_KEY)
    throw new Error("TAURI_SIGNING_PRIVATE_KEY is not set");
  const files = Object.values(bundleFiles(version));
  // The directory must hold exactly the bundles: everything in it is signed
  // or summed and then published.
  const have = readdirSync(dir).sort();
  const want = files.map((f) => f.name).sort();
  if (JSON.stringify(have) !== JSON.stringify(want)) {
    throw new Error(
      `${dir} must hold exactly ${want.join(", ")}; it holds: ${have.join(", ")}`,
    );
  }
  for (const f of files.filter((f) => f.updater))
    sign(path.join(dir, f.name), version);
  const sums = path.join(dir, sumsName(version));
  writeFileSync(sums, sha256Sums(dir, files.map((f) => f.name).sort()));
  sign(sums, version);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  try {
    main(process.argv.slice(2));
  } catch (e) {
    console.error(e.message);
    process.exit(1);
  }
}
