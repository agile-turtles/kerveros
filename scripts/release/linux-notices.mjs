#!/usr/bin/env node
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Notices for the Ubuntu files that the Linux AppImage carries (WebKitGTK,
// GTK, GLib, GStreamer and the rest). The AppImage redistributes them, so it
// must carry their licenses and offer their source. The .deb carries none of
// them: it depends on the system's packages.
//
// Usage (in the Ubuntu container of the release build):
//   node scripts/release/linux-notices.mjs <extracted AppImage dir> <version> <out.txt>
//
// Each file in the AppImage is mapped to the Ubuntu package that owns it
// (`dpkg -S`), and the package's /usr/share/doc/<package>/copyright goes into
// the notices. A shared library that no package owns stops the build: its
// license would be unknown.

import { spawnSync } from "node:child_process";
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  writeFileSync,
} from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

/** Files of the app itself (relative to the AppImage root), not from Ubuntu. */
const OWN = [
  /^[^/]+$/, // AppRun, the .desktop file, .DirIcon and the icon at the root
  /^usr\/bin\/kerveros$/,
  /^usr\/lib\/Kerveros\//,
  /^usr\/share\/applications\/[^/]+\.desktop$/,
  /^usr\/share\/icons\/hicolor\/[^/]+\/apps\/kerveros\.png$/,
];

const isOwn = (rel) => OWN.some((re) => re.test(rel));
const isSharedLib = (rel) => /\.so(\.|$)/.test(path.posix.basename(rel));

/** Every regular file under `root`, as posix paths relative to it (symlinks skipped). */
export function walk(root, rel = "") {
  const out = [];
  for (const name of readdirSync(path.join(root, rel)).sort()) {
    const r = rel ? `${rel}/${name}` : name;
    const st = lstatSync(path.join(root, r));
    if (st.isDirectory()) out.push(...walk(root, r));
    else if (st.isFile()) out.push(r);
  }
  return out;
}

/**
 * The `dpkg -S` pattern for a file of the AppImage. Files that keep their
 * system path (GTK modules, data files) match exactly; libraries that the
 * bundler copied flat into usr/lib match by name.
 */
export function patternFor(rel, exists = existsSync) {
  const abs = `/${rel}`;
  return exists(abs) ? abs : `*/${path.posix.basename(rel)}`;
}

/** Parse `dpkg -S` output into [{ pkgs, file }]; diversion lines are skipped. */
export function parseDpkgS(out) {
  const rows = [];
  for (const line of out.split("\n")) {
    // "pkg1:amd64, pkg2: /path"; "diversion by pkg from: /path" is not ownership.
    const at = line.indexOf(": /");
    if (at < 0 || line.startsWith("diversion by")) continue;
    const pkgs = line
      .slice(0, at)
      .split(", ")
      .map((p) => p.replace(/:[a-z0-9]+$/, ""));
    rows.push({ pkgs, file: line.slice(at + 2) });
  }
  return rows;
}

/** Map each AppImage file to the packages that own it (empty set: none). */
export function owners(files, rows, exists = existsSync) {
  const byPath = new Map();
  const byName = new Map();
  for (const { pkgs, file } of rows) {
    for (const map of [byPath, byName]) {
      const key = map === byPath ? file : path.posix.basename(file);
      if (!map.has(key)) map.set(key, new Set());
      for (const p of pkgs) map.get(key).add(p);
    }
  }
  const result = new Map();
  for (const rel of files) {
    const pat = patternFor(rel, exists);
    const found = pat.startsWith("/")
      ? byPath.get(pat)
      : byName.get(path.posix.basename(rel));
    result.set(rel, found ?? new Set());
  }
  return result;
}

/**
 * The notices text. `owned`: file -> packages; `info`: package ->
 * { version, source, sourceVersion, copyright }.
 */
export function noticesText(version, owned, info) {
  const errors = [];
  const pkgs = new Set();
  const generated = [];
  for (const [rel, set] of owned) {
    if (isOwn(rel)) continue;
    if (set.size === 0) {
      if (isSharedLib(rel)) errors.push(`no Ubuntu package owns ${rel}`);
      else generated.push(rel);
      continue;
    }
    for (const p of set) pkgs.add(p);
  }
  const names = [...pkgs].sort();
  for (const p of names) {
    if (!info.get(p)?.copyright) errors.push(`no copyright file for ${p}`);
  }
  if (errors.length) throw new Error(errors.join("\n"));

  const lines = [
    `Kerveros ${version} for Linux: Ubuntu files in the AppImage`,
    "",
    "The AppImage includes the libraries and data files of the Ubuntu 22.04",
    "(jammy) packages below, unchanged. Each package keeps its own license; its",
    "copyright file follows the list. Kerveros itself is under the GNU",
    "GPL-3.0-or-later (LICENSE.txt), and its other components are listed in",
    "THIRD-PARTY-NOTICES.txt.",
    "",
    "Source code: the source of each package is in the Ubuntu archive, at",
    "https://launchpad.net/ubuntu/+source/<source>/<source version>. For at",
    "least three years after this release, we also give the complete source",
    "code of these package versions to anyone who asks, for no more than the",
    "cost of providing it: write to kerveros@agileturtles.gr.",
    "",
    "Packages (package version; source package and version):",
  ];
  for (const p of names) {
    const i = info.get(p);
    lines.push(`  ${p} ${i.version}; ${i.source} ${i.sourceVersion}`);
  }
  if (generated.length) {
    lines.push(
      "",
      "Files the bundler generated from the packages above (caches, compiled",
      "schemas):",
      ...generated.map((g) => `  ${g}`),
    );
  }
  for (const p of names) {
    lines.push(
      "",
      "=".repeat(78),
      p,
      "=".repeat(78),
      "",
      info.get(p).copyright.trimEnd(),
    );
  }
  return `${lines.join("\n")}\n`;
}

function dpkgS(patterns) {
  const rows = [];
  for (let i = 0; i < patterns.length; i += 200) {
    // Exit status 1 only means that some pattern matched nothing.
    const res = spawnSync("dpkg", ["-S", ...patterns.slice(i, i + 200)], {
      encoding: "utf8",
      maxBuffer: 64 << 20,
    });
    if (res.error) throw res.error;
    rows.push(...parseDpkgS(res.stdout));
  }
  return rows;
}

function packageInfo(names) {
  const info = new Map();
  if (names.length === 0) return info;
  const res = spawnSync(
    "dpkg-query",
    [
      "-W",
      "-f=${Package}\\t${Version}\\t${source:Package}\\t${source:Version}\\n",
      ...names,
    ],
    { encoding: "utf8" },
  );
  if (res.status !== 0) throw new Error(`dpkg-query failed: ${res.stderr}`);
  for (const line of res.stdout.trim().split("\n")) {
    const [name, version, source, sourceVersion] = line.split("\t");
    const doc = `/usr/share/doc/${name}/copyright`;
    info.set(name, {
      version,
      source,
      sourceVersion,
      copyright: existsSync(doc) ? readFileSync(doc, "utf8") : null,
    });
  }
  return info;
}

function main([root, version, out]) {
  if (!root || !version || !out) {
    console.error(
      "usage: linux-notices.mjs <extracted AppImage dir> <version> <out.txt>",
    );
    process.exit(2);
  }
  const files = walk(root);
  const theirs = files.filter((f) => !isOwn(f));
  const rows = dpkgS([...new Set(theirs.map((f) => patternFor(f)))]);
  const owned = owners(files, rows);
  const names = [...new Set([...owned.values()].flatMap((s) => [...s]))].sort();
  const text = noticesText(version, owned, packageInfo(names));
  mkdirSync(path.dirname(out), { recursive: true });
  writeFileSync(out, text);
  const libs = theirs.filter(isSharedLib).length;
  console.log(
    `${out}: ${names.length} Ubuntu packages for ${theirs.length} files (${libs} shared libraries)`,
  );
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  try {
    main(process.argv.slice(2));
  } catch (e) {
    console.error(e.message);
    process.exit(1);
  }
}
