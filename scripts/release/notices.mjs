#!/usr/bin/env node
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Write the third-party notices that ship inside every bundle: each Rust
// crate and npm package the app links or bundles, its license, and the
// license files it ships. Fails on any license outside ALLOWED, so a new
// dependency under a GPL-incompatible license stops the release.
//
// Usage: node scripts/release/notices.mjs <out-file>
// Sources: `cargo metadata` (Cargo.lock, every target) and package-lock.json
// (production dependencies only). Needs the crates downloaded (any cargo
// build or `cargo fetch`) and `npm ci`.

import { execFileSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  writeFileSync,
} from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = fileURLToPath(new URL("../..", import.meta.url));

/**
 * SPDX ids that may be combined with GPL-3.0-or-later. OFL-1.1 covers only
 * the Geist font, which the app embeds as font files; the OFL allows that
 * ("bundled, embedded, redistributed and/or sold with any software").
 */
export const ALLOWED = new Set([
  "0BSD",
  "Apache-2.0",
  "BSD-2-Clause",
  "BSD-3-Clause",
  "BSL-1.0",
  "CC0-1.0",
  "CDLA-Permissive-2.0",
  "GPL-3.0-or-later",
  "ISC",
  "LGPL-2.1-or-later",
  "MIT",
  "MIT-0",
  "MPL-2.0",
  "OFL-1.1",
  "Unicode-3.0",
  "Unicode-DFS-2016",
  "Unlicense",
  "Zlib",
]);
const ALLOWED_EXCEPTIONS = new Set(["LLVM-exception"]);

/**
 * Dev dependencies whose code ships anyway: Tailwind writes its preflight CSS
 * into the bundle, src/index.css imports shadcn's CSS, Vite adds its
 * modulepreload polyfill, and Rolldown adds its runtime helpers.
 */
const SHIPPED_DEV_DEPENDENCIES = ["tailwindcss", "shadcn", "vite", "rolldown"];

/** Standard texts (scripts/release/licenses/<id>.txt), first choice first. */
const STANDARD_TEXTS = ["MIT", "BSD-3-Clause", "MPL-2.0"];

function spdxIds(expr) {
  return expr
    .replace(/\//g, " OR ")
    .replace(/[()]/g, " ")
    .split(/\s+/)
    .filter(
      (t) =>
        t && !["AND", "OR", "WITH"].includes(t) && !ALLOWED_EXCEPTIONS.has(t),
    );
}

/**
 * The standard license texts for a package that ships no license file: one
 * text for a choice ("A OR B"), every text for "A AND B". Null when a needed
 * text is not in scripts/release/licenses/.
 */
export function standardTextIds(expr) {
  const ids = spdxIds(expr);
  if (/\bAND\b/.test(expr))
    return ids.every((id) => STANDARD_TEXTS.includes(id))
      ? [...new Set(ids)]
      : null;
  const pick = STANDARD_TEXTS.find((id) => ids.includes(id));
  return pick ? [pick] : null;
}

/** True when an SPDX expression (legacy "/" = OR) can be met with ALLOWED licenses. */
export function licenseAllowed(expr) {
  if (!expr) return false;
  const tokens = expr
    .replace(/\//g, " OR ")
    .replace(/([()])/g, " $1 ")
    .split(/\s+/)
    .filter(Boolean);
  let i = 0;
  const atom = () => {
    const t = tokens[i++];
    if (t === "(") {
      const v = or();
      if (tokens[i++] !== ")")
        throw new Error(`bad license expression: ${expr}`);
      return v;
    }
    if (!t || ["AND", "OR", "WITH", ")"].includes(t))
      throw new Error(`bad license expression: ${expr}`);
    let ok = ALLOWED.has(t);
    if (tokens[i] === "WITH") {
      i++;
      ok = ok && ALLOWED_EXCEPTIONS.has(tokens[i++]);
    }
    return ok;
  };
  const and = () => {
    let v = atom();
    while (tokens[i] === "AND") {
      i++;
      v = atom() && v;
    }
    return v;
  };
  const or = () => {
    let v = and();
    while (tokens[i] === "OR") {
      i++;
      v = and() || v;
    }
    return v;
  };
  const v = or();
  if (i !== tokens.length) throw new Error(`bad license expression: ${expr}`);
  return v;
}

const LICENSE_FILE =
  /^(licen[cs]e|copying|notice|unlicense|copyright)([-._].*)?$/i;

function licenseTexts(dir) {
  if (!existsSync(dir)) return [];
  return readdirSync(dir)
    .filter((f) => LICENSE_FILE.test(f))
    .sort()
    .map((f) =>
      readFileSync(path.join(dir, f), "utf8").replace(/\r\n/g, "\n").trim(),
    );
}

function rustPackages() {
  const meta = JSON.parse(
    execFileSync("cargo", ["metadata", "--format-version", "1", "--locked"], {
      cwd: path.join(ROOT, "src-tauri"),
      maxBuffer: 256 * 1024 * 1024,
      encoding: "utf8",
    }),
  );
  const pkgs = new Map(meta.packages.map((p) => [p.id, p]));
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  const root = meta.resolve.root;
  // Normal dependencies only: build and dev dependencies never ship.
  const seen = new Set();
  const stack = [root];
  while (stack.length) {
    const id = stack.pop();
    if (seen.has(id)) continue;
    seen.add(id);
    for (const d of nodes.get(id).deps) {
      if (d.dep_kinds.some((k) => k.kind === null)) stack.push(d.pkg);
    }
  }
  seen.delete(root);
  return [...seen].map((id) => {
    const p = pkgs.get(id);
    return {
      kind: "Rust crate",
      name: p.name,
      version: p.version,
      license: p.license,
      url: p.repository || `https://crates.io/crates/${p.name}`,
      texts: licenseTexts(path.dirname(p.manifest_path)),
    };
  });
}

/** The Rust standard library, which every Rust program links statically. */
function rustStd() {
  const rustc = (...args) =>
    execFileSync("rustc", args, { encoding: "utf8" }).trim();
  const sysroot = rustc("--print", "sysroot");
  const mit = readFileSync(
    path.join(ROOT, "scripts/release/licenses/MIT.txt"),
    "utf8",
  ).replace(
    "Copyright (c) <year> <copyright holders>",
    "Copyright (c) The Rust Project Developers (see https://thanks.rust-lang.org)",
  );
  const unicode = readFileSync(
    path.join(sysroot, "share/doc/rust/licenses/Unicode-3.0.txt"),
    "utf8",
  );
  return {
    kind: "Rust toolchain",
    name: "Rust standard library (std, core, alloc)",
    version: rustc("--version").split(" ")[1],
    license: "(MIT OR Apache-2.0) AND Unicode-3.0",
    url: "https://github.com/rust-lang/rust/tree/master/library",
    texts: [mit.trim(), unicode.replace(/\r\n/g, "\n").trim()],
  };
}

function npmPackages() {
  const lock = JSON.parse(
    readFileSync(path.join(ROOT, "package-lock.json"), "utf8"),
  ).packages;
  const resolve = (from, name) => {
    let base = from;
    for (;;) {
      const key = `${base ? `${base}/` : ""}node_modules/${name}`;
      if (lock[key]) return key;
      if (!base) return null;
      const at = base.lastIndexOf("/node_modules/");
      base = at < 0 ? "" : base.slice(0, at);
    }
  };
  const seen = new Set();
  // Shipped dev dependencies count, but not their own dependencies (tools).
  for (const n of SHIPPED_DEV_DEPENDENCIES) seen.add(resolve("", n));
  const stack = Object.keys(lock[""].dependencies ?? {}).map((n) =>
    resolve("", n),
  );
  while (stack.length) {
    const key = stack.pop();
    if (!key || seen.has(key)) continue;
    seen.add(key);
    const p = lock[key];
    for (const n of Object.keys({
      ...p.dependencies,
      ...p.optionalDependencies,
    }))
      stack.push(resolve(key, n));
  }
  return [...seen]
    .filter((key) => existsSync(path.join(ROOT, key)))
    .map((key) => {
      const p = lock[key];
      const name = key.slice(
        key.lastIndexOf("node_modules/") + "node_modules/".length,
      );
      return {
        kind: "npm package",
        name,
        version: p.version,
        license: p.license,
        url: `https://www.npmjs.com/package/${name}`,
        texts: licenseTexts(path.join(ROOT, key)),
      };
    });
}

export function render(packages) {
  const sorted = [...packages].sort((a, b) =>
    `${a.kind} ${a.name} ${a.version}`.localeCompare(
      `${b.kind} ${b.name} ${b.version}`,
    ),
  );
  const byText = new Map();
  for (const p of sorted) {
    for (const t of p.texts) {
      if (!byText.has(t)) byText.set(t, []);
      byText.get(t).push(`${p.name} ${p.version}`);
    }
  }
  const out = [
    "Kerveros third-party notices",
    "",
    "Kerveros is licensed under the GNU General Public License, version 3 or",
    "later (see LICENSE). It includes the third-party software below, each",
    "under the license shown. Generated by scripts/release/notices.mjs.",
    "",
    "== Packages ==",
    "",
    ...sorted.map(
      (p) => `${p.name} ${p.version} (${p.kind}): ${p.license}\n  ${p.url}`,
    ),
    "",
    "== License texts ==",
  ];
  for (const [text, users] of byText) {
    out.push(
      "",
      "-".repeat(78),
      `Used by: ${users.join(", ")}`,
      "-".repeat(78),
      "",
      text,
    );
  }
  return `${out.join("\n")}\n`;
}

function main([outFile]) {
  if (!outFile) {
    console.error("usage: notices.mjs <out-file>");
    process.exit(2);
  }
  const packages = [...rustPackages(), rustStd(), ...npmPackages()];
  const bad = packages.filter((p) => !licenseAllowed(p.license));
  if (bad.length) {
    console.error(
      "licenses outside the allow-list (scripts/release/notices.mjs ALLOWED):",
    );
    for (const p of bad)
      console.error(
        `  ${p.name} ${p.version} (${p.kind}): ${p.license ?? "(none)"}`,
      );
    process.exit(1);
  }
  const noText = [];
  for (const p of packages.filter((p) => !p.texts.length)) {
    const ids = standardTextIds(p.license);
    if (!ids) noText.push(p);
    else
      p.texts = ids.map((id) =>
        readFileSync(
          path.join(ROOT, "scripts/release/licenses", `${id}.txt`),
          "utf8",
        ).trim(),
      );
  }
  if (noText.length) {
    console.error(
      "packages with no license file and no standard text in scripts/release/licenses/:",
    );
    for (const p of noText)
      console.error(`  ${p.name} ${p.version} (${p.kind}): ${p.license}`);
    process.exit(1);
  }
  mkdirSync(path.dirname(path.resolve(outFile)), { recursive: true });
  writeFileSync(outFile, render(packages));
  console.log(`${outFile}: ${packages.length} packages`);
}

if (process.argv[1] === fileURLToPath(import.meta.url))
  main(process.argv.slice(2));
