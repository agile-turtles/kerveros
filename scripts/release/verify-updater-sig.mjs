#!/usr/bin/env node
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Verify a Tauri updater signature (.sig) against the release key that every
// shipped build trusts. Exits non-zero if the signature does not verify.
//
// Usage: node scripts/release/verify-updater-sig.mjs <file> <file.sig> [--version X.Y.Z]
//
// The key is the pubkey in src-tauri/tauri.conf.json, and it must be
// RELEASE_PUBKEY byte for byte: a change to the pubkey in the repo cannot make
// this check pass. (A minisign key id is not derived from the key, so the id
// alone proves nothing.) With --version, the signed trusted comment must name
// that version (the app turns on `requireSignedVersion`).
//
// Used by the release workflow (sign job) and the script that mirrors a
// release to the download site.

import { createHash, createPublicKey, verify } from "node:crypto";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

/** Minisign key id of the updater key in every shipped build. Never rotate. */
export const RELEASE_KEY_ID = "22384A4AACEE7A38";

/** The updater key in every shipped build (minisign `-P` form). Never rotate. */
export const RELEASE_PUBKEY =
  "RWQ4eu6sSko4Iva3RZglOS6E4axF1ODcHuae2pA8YEi4b5XUzqA2Go4/";

const b64 = (s) => Buffer.from(s.trim(), "base64");
const keyIdHex = (buf) =>
  Buffer.from(buf.subarray(2, 10)).reverse().toString("hex").toUpperCase();

/** The raw minisign public key (`Ed` | key id 8 | key 32) of a Tauri pubkey string. */
function rawPubkey(pubkeyB64) {
  return b64(b64(pubkeyB64).toString("utf8").split("\n")[1]);
}

export function keyIdOf(pubkeyB64) {
  return keyIdHex(rawPubkey(pubkeyB64));
}

/** The minisign `-P` form of a Tauri pubkey string. */
export function minisignKeyOf(pubkeyB64) {
  return rawPubkey(pubkeyB64).toString("base64");
}

export function confPubkey() {
  const confPath = new URL("../../src-tauri/tauri.conf.json", import.meta.url);
  return JSON.parse(readFileSync(confPath, "utf8")).plugins.updater.pubkey;
}

/** The version a signature was bound to (`tauri signer sign --app-version`), if any. */
export function signedVersion(trustedComment) {
  for (const field of trustedComment.split("\t")) {
    if (field.startsWith("version:")) return field.slice("version:".length);
  }
  return null;
}

/**
 * Verify `data` against a Tauri `.sig` file's text. Throws on any failure.
 * `key`: the minisign key (`-P` form) the pubkey must be. `keyId`: the id the
 * pubkey must have (for test keys). `version`: the version the signature must
 * be bound to.
 */
export function verifyUpdaterSig(
  data,
  sigText,
  pubkeyB64,
  { key: pinned, keyId, version } = {},
) {
  const pub = rawPubkey(pubkeyB64);
  if (pinned && !pub.equals(b64(pinned))) {
    throw new Error(
      `the pubkey (key id ${keyIdHex(pub)}) is not the release key ${pinned}`,
    );
  }
  if (keyId && keyIdHex(pub) !== keyId) {
    throw new Error(
      `the pubkey has key id ${keyIdHex(pub)}, expected ${keyId}`,
    );
  }
  // .sig = base64("untrusted comment\n<base64: alg 2 | key id 8 | sig 64>\ntrusted comment: ...\n<base64 global sig>\n")
  const lines = b64(sigText).toString("utf8").split("\n");
  if (lines.length < 4 || !lines[2].startsWith("trusted comment: ")) {
    throw new Error("not a Tauri updater signature");
  }
  const sig = b64(lines[1]);
  const trusted = lines[2].slice("trusted comment: ".length);
  const globalSig = b64(lines[3]);
  if (!pub.subarray(2, 10).equals(sig.subarray(2, 10))) {
    throw new Error(
      `key id mismatch: signed by ${keyIdHex(sig)}, the app trusts ${keyIdHex(pub)}`,
    );
  }
  const key = createPublicKey({
    key: {
      kty: "OKP",
      crv: "Ed25519",
      x: pub.subarray(10).toString("base64url"),
    },
    format: "jwk",
  });
  // "ED" = prehashed (BLAKE2b-512) minisign signature, which the Tauri signer emits.
  const signed =
    sig.subarray(0, 2).toString() === "ED"
      ? createHash("blake2b512").update(data).digest()
      : data;
  const sigBytes = sig.subarray(10);
  if (!verify(null, signed, key, sigBytes))
    throw new Error("signature does NOT verify");
  if (
    !verify(
      null,
      Buffer.concat([sigBytes, Buffer.from(trusted, "utf8")]),
      key,
      globalSig,
    )
  ) {
    throw new Error("trusted comment does NOT verify");
  }
  const bound = signedVersion(trusted);
  if (version && bound !== version) {
    throw new Error(
      `signature is bound to version ${bound ?? "(none)"}, expected ${version}`,
    );
  }
  return { keyId: keyIdHex(pub), version: bound };
}

function main(argv) {
  const args = [...argv];
  let version;
  const at = args.indexOf("--version");
  if (at >= 0) {
    version = args[at + 1];
    args.splice(at, 2);
  }
  const [file, sigFile] = args;
  if (!file || !sigFile || (at >= 0 && !version)) {
    console.error(
      "usage: verify-updater-sig.mjs <file> <file.sig> [--version X.Y.Z]",
    );
    process.exit(2);
  }
  try {
    const res = verifyUpdaterSig(
      readFileSync(file),
      readFileSync(sigFile, "utf8"),
      confPubkey(),
      {
        key: RELEASE_PUBKEY,
        version,
      },
    );
    console.log(
      `ok: ${file} (key id ${res.keyId}${res.version ? `, version ${res.version}` : ""})`,
    );
  } catch (e) {
    console.error(`${file}: ${e.message}`);
    process.exit(1);
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url))
  main(process.argv.slice(2));
