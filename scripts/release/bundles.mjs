#!/usr/bin/env node
// SPDX-License-Identifier: GPL-3.0-or-later
//
// The release file names and the updater manifest. The names are a contract:
// the box symlinks, the download page and every installed app's latest.json
// lookups use them, so they stay the 1.2.0 names.
//
//   node scripts/release/bundles.mjs collect <macos|linux|windows> <version> <out-dir>
//       copy one platform's bundles out of src-tauri/target under their release names
//   node scripts/release/bundles.mjs gather <artifacts-dir> <version> <out-dir>
//       copy each platform's bundles from <artifacts-dir>/bundles-<platform>/,
//       which must hold exactly that platform's files
//   node scripts/release/bundles.mjs latest-json <dir> <version> <base-url> [pub-date]
//       print latest.json for the signed files in <dir>
//   node scripts/release/bundles.mjs names <version>
//       print every release file name, one per line

import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
} from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = fileURLToPath(new URL("../..", import.meta.url));

/** Release file names for `version`. `updater: true` files get a .sig. */
export function bundleFiles(version) {
  return {
    dmg: { name: `Kerveros_${version}_universal.dmg`, updater: false },
    app: { name: "Kerveros_universal.app.tar.gz", updater: true },
    appimage: { name: `Kerveros_${version}_amd64.AppImage`, updater: true },
    deb: { name: `Kerveros_${version}_amd64.deb`, updater: true },
    nsis: { name: `Kerveros_${version}_x64-setup.exe`, updater: true },
    msi: { name: `Kerveros_${version}_x64_en-US.msi`, updater: true },
  };
}

export function sumsName(version) {
  return `Kerveros_${version}_SHA256SUMS.txt`;
}

/**
 * latest.json keys. The updater looks up `{os}-{arch}-{installer}` first and
 * then `{os}-{arch}`, so a .deb or .msi install gets its own package instead
 * of the AppImage or the NSIS installer.
 */
export const UPDATER_KEYS = {
  "darwin-aarch64": "app",
  "darwin-x86_64": "app",
  "linux-x86_64": "appimage",
  "linux-x86_64-appimage": "appimage",
  "linux-x86_64-deb": "deb",
  "windows-x86_64": "nsis",
  "windows-x86_64-nsis": "nsis",
  "windows-x86_64-msi": "msi",
};

/** The bundles each build job makes. */
export const PLATFORM_FILES = {
  macos: ["dmg", "app"],
  linux: ["appimage", "deb"],
  windows: ["nsis", "msi"],
};

/**
 * The sign job's input: each platform's artifact may supply only that
 * platform's files, and nothing else reaches the release.
 */
export function gather(artifactsDir, version, outDir) {
  const files = bundleFiles(version);
  mkdirSync(outDir, { recursive: true });
  const extra = readdirSync(artifactsDir).filter(
    (d) => !Object.keys(PLATFORM_FILES).some((p) => d === `bundles-${p}`),
  );
  if (extra.length)
    throw new Error(`unexpected artifacts: ${extra.join(", ")}`);
  for (const [platform, kinds] of Object.entries(PLATFORM_FILES)) {
    const dir = path.join(artifactsDir, `bundles-${platform}`);
    const want = kinds.map((k) => files[k].name);
    const have = existsSync(dir) ? readdirSync(dir).sort() : [];
    if (JSON.stringify(have) !== JSON.stringify([...want].sort())) {
      throw new Error(
        `bundles-${platform} must hold exactly ${want.join(", ")}; it holds: ${have.join(", ") || "nothing"}`,
      );
    }
    for (const name of want)
      copyFileSync(path.join(dir, name), path.join(outDir, name));
  }
}

/** Where `tauri build` leaves each bundle, relative to src-tauri/target. */
function builtPaths(platform, version) {
  const files = bundleFiles(version);
  const mac = "universal-apple-darwin/release/bundle";
  const rel = "release/bundle";
  const map = {
    macos: {
      dmg: `${mac}/dmg/${files.dmg.name}`,
      app: `${mac}/macos/Kerveros.app.tar.gz`,
    },
    linux: {
      appimage: `${rel}/appimage/${files.appimage.name}`,
      deb: `${rel}/deb/${files.deb.name}`,
    },
    windows: {
      nsis: `${rel}/nsis/${files.nsis.name}`,
      msi: `${rel}/msi/${files.msi.name}`,
    },
  };
  if (!map[platform]) throw new Error(`unknown platform ${platform}`);
  return map[platform];
}

export function collect(
  platform,
  version,
  outDir,
  targetDir = path.join(ROOT, "src-tauri/target"),
) {
  const files = bundleFiles(version);
  mkdirSync(outDir, { recursive: true });
  const copied = [];
  for (const [kind, rel] of Object.entries(builtPaths(platform, version))) {
    const from = path.join(targetDir, rel);
    if (!existsSync(from)) throw new Error(`missing bundle: ${from}`);
    copyFileSync(from, path.join(outDir, files[kind].name));
    copied.push(files[kind].name);
  }
  return copied;
}

export function latestJson(dir, version, baseUrl, pubDate) {
  const files = bundleFiles(version);
  const platforms = {};
  for (const [key, kind] of Object.entries(UPDATER_KEYS)) {
    const name = files[kind].name;
    const sigPath = path.join(dir, `${name}.sig`);
    if (!existsSync(path.join(dir, name)) || !existsSync(sigPath)) {
      throw new Error(`missing ${name} or its .sig in ${dir}`);
    }
    const signature = readFileSync(sigPath, "utf8").trim();
    if (!signature) throw new Error(`empty signature: ${sigPath}`);
    platforms[key] = { signature, url: `${baseUrl}/v${version}/${name}` };
  }
  if (Number.isNaN(Date.parse(pubDate)))
    throw new Error(`pub_date is not a date: ${pubDate}`);
  return {
    version,
    notes: `Kerveros ${version}. See https://kerveros.agileturtles.gr/changelog.html`,
    pub_date: pubDate,
    platforms,
  };
}

function main([cmd, ...args]) {
  if (cmd === "collect" && args.length === 3) {
    for (const name of collect(args[0], args[1], args[2])) console.log(name);
  } else if (cmd === "gather" && args.length === 3) {
    gather(args[0], args[1], args[2]);
  } else if (
    cmd === "latest-json" &&
    (args.length === 3 || args.length === 4)
  ) {
    const pubDate =
      args[3] || new Date().toISOString().replace(/\.\d{3}Z$/, "Z");
    console.log(
      JSON.stringify(
        latestJson(args[0], args[1], args[2].replace(/\/$/, ""), pubDate),
        null,
        2,
      ),
    );
  } else if (cmd === "names" && args.length === 1) {
    for (const f of Object.values(bundleFiles(args[0]))) console.log(f.name);
    console.log(sumsName(args[0]));
  } else {
    console.error("usage: bundles.mjs collect <platform> <version> <out-dir>");
    console.error(
      "       bundles.mjs gather <artifacts-dir> <version> <out-dir>",
    );
    console.error(
      "       bundles.mjs latest-json <dir> <version> <base-url> [pub-date]",
    );
    console.error("       bundles.mjs names <version>");
    process.exit(2);
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  try {
    main(process.argv.slice(2));
  } catch (e) {
    console.error(e.message);
    process.exit(1);
  }
}
