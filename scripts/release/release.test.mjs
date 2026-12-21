// SPDX-License-Identifier: GPL-3.0-or-later
// Release chain tests (audit group D). Run in CI by `npm run test`.

import { execFileSync } from "node:child_process";
import {
  createHash,
  generateKeyPairSync,
  randomBytes,
  sign,
} from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import {
  PLATFORM_FILES,
  UPDATER_KEYS,
  bundleFiles,
  gather,
  latestJson,
} from "./bundles.mjs";
import { checkVersions, versionFields } from "./check-version.mjs";
import { licenseAllowed, standardTextIds } from "./notices.mjs";
import {
  RELEASE_KEY_ID,
  RELEASE_PUBKEY,
  confPubkey,
  keyIdOf,
  minisignKeyOf,
  verifyUpdaterSig,
} from "./verify-updater-sig.mjs";

/**
 * A throwaway key in the Tauri (minisign) format, and a signer for it.
 * `keyId` (raw, as stored) forges another key's id: minisign ids are not
 * derived from the key.
 */
function throwawayKey(keyId = randomBytes(8)) {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const raw = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url");
  const pubText = `untrusted comment: minisign public key\n${Buffer.concat([Buffer.from("Ed"), keyId, raw]).toString("base64")}\n`;
  const pubkey = Buffer.from(pubText).toString("base64");
  const signFile = (data, trusted) => {
    const sig = sign(
      null,
      createHash("blake2b512").update(data).digest(),
      privateKey,
    );
    const global = sign(
      null,
      Buffer.concat([sig, Buffer.from(trusted)]),
      privateKey,
    );
    const text = [
      "untrusted comment: signature from tauri secret key",
      Buffer.concat([Buffer.from("ED"), keyId, sig]).toString("base64"),
      `trusted comment: ${trusted}`,
      global.toString("base64"),
      "",
    ].join("\n");
    return Buffer.from(text).toString("base64");
  };
  return { pubkey, keyId: keyIdOf(pubkey), signFile };
}

describe("D6: updater signatures", () => {
  it("the shipped pubkey is the pinned release key", () => {
    expect(keyIdOf(confPubkey())).toBe(RELEASE_KEY_ID);
    expect(RELEASE_KEY_ID).toBe("22384A4AACEE7A38");
    expect(minisignKeyOf(confPubkey())).toBe(RELEASE_PUBKEY);
    expect(RELEASE_PUBKEY).toBe(
      "RWQ4eu6sSko4Iva3RZglOS6E4axF1ODcHuae2pA8YEi4b5XUzqA2Go4/",
    );
  });

  it("refuses a key that only copies the release key id (R5)", () => {
    const forged = throwawayKey(Buffer.from(RELEASE_KEY_ID, "hex").reverse());
    expect(forged.keyId).toBe(RELEASE_KEY_ID);
    const data = Buffer.from("attacker bundle");
    const sig = forged.signFile(data, "timestamp:1\tfile:x\tversion:2.0.0");
    expect(() =>
      verifyUpdaterSig(data, sig, forged.pubkey, {
        key: RELEASE_PUBKEY,
        version: "2.0.0",
      }),
    ).toThrow(/not the release key/);
  });

  it("accepts a good signature bound to the version", () => {
    const k = throwawayKey();
    const data = Buffer.from("bundle bytes");
    const sig = k.signFile(data, "timestamp:1\tfile:x\tversion:2.0.0");
    expect(
      verifyUpdaterSig(data, sig, k.pubkey, {
        keyId: k.keyId,
        version: "2.0.0",
      }),
    ).toEqual({
      keyId: k.keyId,
      version: "2.0.0",
    });
  });

  it("rejects another key, a swapped pubkey, changed bytes and a wrong version", () => {
    const k = throwawayKey();
    const other = throwawayKey();
    const data = Buffer.from("bundle bytes");
    const sig = k.signFile(data, "timestamp:1\tfile:x\tversion:2.0.0");
    // Signed by a key the app does not trust.
    expect(() => verifyUpdaterSig(data, sig, other.pubkey)).toThrow(
      /key id mismatch/,
    );
    // A repo pubkey swapped for the signer's own key fails the pinned id.
    expect(() =>
      verifyUpdaterSig(data, sig, k.pubkey, { keyId: RELEASE_KEY_ID }),
    ).toThrow(/expected 22384A4AACEE7A38/);
    expect(() =>
      verifyUpdaterSig(Buffer.from("other bytes"), sig, k.pubkey),
    ).toThrow(/does NOT verify/);
    expect(() =>
      verifyUpdaterSig(data, sig, k.pubkey, { version: "2.0.1" }),
    ).toThrow(/bound to version 2.0.0/);
    const unbound = k.signFile(data, "timestamp:1\tfile:x");
    expect(() =>
      verifyUpdaterSig(data, unbound, k.pubkey, { version: "2.0.0" }),
    ).toThrow(/\(none\)/);
  });

  it("the app requires signed versions", async () => {
    const conf = (
      await import("../../src-tauri/tauri.conf.json", {
        with: { type: "json" },
      })
    ).default;
    expect(conf.plugins.updater.requireSignedVersion).toBe(true);
  });
});

describe("D6: tag and version gate", () => {
  it("every version field matches today", () => {
    const fields = versionFields();
    const version = fields["package.json"];
    expect(checkVersions(`v${version}`, fields)).toBe(version);
    expect(Object.keys(fields)).toHaveLength(6);
  });

  it("names every field that differs from the tag", () => {
    const fields = {
      "package.json": "2.0.0",
      "src-tauri/Cargo.toml": "1.2.0",
      "src-tauri/tauri.conf.json": "2.0.0",
    };
    expect(() => checkVersions("v2.0.0", fields)).toThrow(
      /src-tauri\/Cargo.toml: 1.2.0/,
    );
    expect(() => checkVersions("2.0.0", fields)).toThrow(/tag must look like/);
    expect(() => checkVersions("v2.0.0-rc1", fields)).toThrow(
      /tag must look like/,
    );
  });
});

describe("D2: latest.json", () => {
  const dir = mkdtempSync(path.join(tmpdir(), "kerveros-latest-"));
  const files = bundleFiles("2.0.0");
  for (const f of Object.values(files)) {
    writeFileSync(path.join(dir, f.name), "x");
    if (f.updater)
      writeFileSync(path.join(dir, `${f.name}.sig`), `sig-of-${f.name}\n`);
  }

  it("serves .deb and .msi installs their own package", () => {
    const json = latestJson(
      dir,
      "2.0.0",
      "https://kerveros.agileturtles.gr",
      "2026-12-21T10:00:00Z",
    );
    const url = (key) => json.platforms[key].url;
    expect(Object.keys(json.platforms).sort()).toEqual(
      Object.keys(UPDATER_KEYS).sort(),
    );
    expect(url("linux-x86_64-deb")).toBe(
      "https://kerveros.agileturtles.gr/v2.0.0/Kerveros_2.0.0_amd64.deb",
    );
    expect(url("windows-x86_64-msi")).toBe(
      "https://kerveros.agileturtles.gr/v2.0.0/Kerveros_2.0.0_x64_en-US.msi",
    );
    // The bare keys stay as 1.2.0 shipped them.
    expect(url("linux-x86_64")).toMatch(/_amd64\.AppImage$/);
    expect(url("windows-x86_64")).toMatch(/_x64-setup\.exe$/);
    expect(url("darwin-aarch64")).toMatch(
      /\/Kerveros_universal\.app\.tar\.gz$/,
    );
    expect(json.platforms["linux-x86_64-deb"].signature).toBe(
      "sig-of-Kerveros_2.0.0_amd64.deb",
    );
  });

  it("refuses a missing signature or a bad date", () => {
    const partial = mkdtempSync(path.join(tmpdir(), "kerveros-latest-"));
    mkdirSync(partial, { recursive: true });
    expect(() =>
      latestJson(partial, "2.0.0", "https://x", "2026-12-21T10:00:00Z"),
    ).toThrow(/missing/);
    expect(() => latestJson(dir, "2.0.0", "https://x", "")).toThrow(/pub_date/);
  });

  it("keeps the 1.2.0 release file names", () => {
    const names = Object.values(bundleFiles("1.2.0")).map((f) => f.name);
    expect(names.sort()).toEqual(
      [
        "Kerveros_1.2.0_amd64.AppImage",
        "Kerveros_1.2.0_amd64.deb",
        "Kerveros_1.2.0_universal.dmg",
        "Kerveros_1.2.0_x64-setup.exe",
        "Kerveros_1.2.0_x64_en-US.msi",
        "Kerveros_universal.app.tar.gz",
      ].sort(),
    );
  });
});

describe("D1: the sign job takes only each platform's own files", () => {
  const setup = (extra) => {
    const root = mkdtempSync(path.join(tmpdir(), "kerveros-gather-"));
    const files = bundleFiles("2.0.0");
    for (const [platform, kinds] of Object.entries(PLATFORM_FILES)) {
      mkdirSync(path.join(root, `bundles-${platform}`));
      for (const k of kinds)
        writeFileSync(path.join(root, `bundles-${platform}`, files[k].name), k);
    }
    extra?.(root, files);
    return root;
  };

  it("copies the six bundles", () => {
    const out = mkdtempSync(path.join(tmpdir(), "kerveros-out-"));
    gather(setup(), "2.0.0", out);
    expect(
      readFileSync(path.join(out, "Kerveros_2.0.0_amd64.deb"), "utf8"),
    ).toBe("deb");
  });

  it("refuses a file from the wrong platform, an extra file or an extra artifact", () => {
    const out = () => mkdtempSync(path.join(tmpdir(), "kerveros-out-"));
    const wrong = setup((root, files) =>
      writeFileSync(
        path.join(root, "bundles-linux", files.nsis.name),
        "planted installer",
      ),
    );
    expect(() => gather(wrong, "2.0.0", out())).toThrow(
      /bundles-linux must hold exactly/,
    );
    const extra = setup((root) =>
      writeFileSync(path.join(root, "bundles-macos", "run-me.sh"), "x"),
    );
    expect(() => gather(extra, "2.0.0", out())).toThrow(
      /bundles-macos must hold exactly/,
    );
    const artifact = setup((root) =>
      mkdirSync(path.join(root, "bundles-evil")),
    );
    expect(() => gather(artifact, "2.0.0", out())).toThrow(
      /unexpected artifacts: bundles-evil/,
    );
  });
});

describe("D5: license allow-list", () => {
  it("picks a standard text for a package that ships no license file", () => {
    expect(standardTextIds("Zlib OR Apache-2.0 OR MIT")).toEqual(["MIT"]);
    expect(standardTextIds("MIT/Apache-2.0")).toEqual(["MIT"]);
    expect(standardTextIds("MPL-2.0")).toEqual(["MPL-2.0"]);
    expect(standardTextIds("BSD-3-Clause AND MIT")).toEqual([
      "BSD-3-Clause",
      "MIT",
    ]);
    expect(standardTextIds("Apache-2.0 AND MIT")).toBeNull();
    expect(standardTextIds("Unicode-3.0")).toBeNull();
  });

  it("accepts GPL-3.0-compatible expressions", () => {
    for (const e of [
      "MIT",
      "MIT OR Apache-2.0",
      "MIT/Apache-2.0",
      "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
      "ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause",
      "(MIT OR Apache-2.0) AND Unicode-3.0",
      "MIT OR Apache-2.0 OR LGPL-2.1-or-later",
    ]) {
      expect(licenseAllowed(e), e).toBe(true);
    }
  });

  it("rejects anything else", () => {
    for (const e of [
      undefined,
      "",
      "OpenSSL",
      "MIT AND OpenSSL",
      "GPL-2.0-only",
      "SSPL-1.0",
      "BUSL-1.1",
      "Apache-2.0 WITH Commons-Clause",
    ]) {
      expect(licenseAllowed(e), String(e)).toBe(false);
    }
    expect(() => licenseAllowed("MIT AND")).toThrow(/bad license expression/);
  });
});

describe("D9: license headers", () => {
  it("every source file names its license", () => {
    const files = execFileSync(
      "git",
      [
        "ls-files",
        "src",
        "src-tauri/src",
        "src-tauri/tests",
        "src-tauri/build.rs",
        "scripts",
        "vite.config.ts",
      ],
      { encoding: "utf8" },
    )
      .split("\n")
      .filter((f) => /\.(rs|ts|tsx|js|mjs|css|sh)$/.test(f));
    expect(files.length).toBeGreaterThan(70);
    const missing = files.filter(
      (f) =>
        !/SPDX-License-Identifier: (GPL-3\.0-or-later|MIT)\b/.test(
          readFileSync(f, "utf8").slice(0, 300),
        ),
    );
    expect(missing).toEqual([]);
  });
});

describe("R3: notices for the Ubuntu files in the AppImage", async () => {
  const { noticesText, owners, parseDpkgS, patternFor } =
    await import("./linux-notices.mjs");
  const exists = (p) =>
    p === "/usr/lib/x86_64-linux-gnu/gtk-3.0/3.0.0/immodules/im-ibus.so";
  const files = [
    "AppRun",
    "usr/bin/kerveros",
    "usr/lib/Kerveros/LICENSE.txt",
    "usr/lib/libgtk-3.so.0",
    "usr/lib/x86_64-linux-gnu/gtk-3.0/3.0.0/immodules/im-ibus.so",
    "usr/lib/x86_64-linux-gnu/gdk-pixbuf-2.0/2.10.0/loaders.cache",
  ];
  const dpkg = [
    "libgtk-3-0:amd64: /usr/lib/x86_64-linux-gnu/libgtk-3.so.0",
    "libgtk-3-dev:amd64, libgtk-3-0:amd64: /usr/lib/x86_64-linux-gnu/libgtk-3.so.0",
    "ibus-gtk3:amd64: /usr/lib/x86_64-linux-gnu/gtk-3.0/3.0.0/immodules/im-ibus.so",
    "diversion by foo from: /usr/lib/x86_64-linux-gnu/libgtk-3.so.0",
  ].join("\n");
  const info = new Map([
    [
      "libgtk-3-0",
      {
        version: "3.24.33-1",
        source: "gtk+3.0",
        sourceVersion: "3.24.33-1",
        copyright: "GTK is LGPL-2.1+\n",
      },
    ],
    [
      "libgtk-3-dev",
      {
        version: "3.24.33-1",
        source: "gtk+3.0",
        sourceVersion: "3.24.33-1",
        copyright: "GTK is LGPL-2.1+\n",
      },
    ],
    [
      "ibus-gtk3",
      {
        version: "1.5.26",
        source: "ibus",
        sourceVersion: "1.5.26",
        copyright: "ibus is LGPL-2.1+\n",
      },
    ],
  ]);

  it("matches flat libraries by name and kept paths exactly", () => {
    expect(patternFor("usr/lib/libgtk-3.so.0", exists)).toBe("*/libgtk-3.so.0");
    expect(patternFor(files[4], exists)).toBe(`/${files[4]}`);
    const owned = owners(files, parseDpkgS(dpkg), exists);
    expect([...owned.get("usr/lib/libgtk-3.so.0")].sort()).toEqual([
      "libgtk-3-0",
      "libgtk-3-dev",
    ]);
    expect([...owned.get(files[4])]).toEqual(["ibus-gtk3"]);
  });

  it("writes every package's copyright text and the source offer", () => {
    const text = noticesText(
      "2.0.0",
      owners(files, parseDpkgS(dpkg), exists),
      info,
    );
    expect(text).toContain("ibus-gtk3 1.5.26; ibus 1.5.26");
    expect(text).toContain("GTK is LGPL-2.1+");
    expect(text).toContain("kerveros@agileturtles.gr");
    expect(text).toContain("gdk-pixbuf-2.0/2.10.0/loaders.cache");
    expect(text).not.toContain("usr/bin/kerveros");
  });

  it("stops on a shared library no package owns, or a missing copyright", () => {
    const stray = [...files, "usr/lib/libmystery.so.1"];
    expect(() =>
      noticesText("2.0.0", owners(stray, parseDpkgS(dpkg), exists), info),
    ).toThrow(/no Ubuntu package owns usr\/lib\/libmystery\.so\.1/);
    const noText = new Map(info);
    noText.set("ibus-gtk3", { ...info.get("ibus-gtk3"), copyright: null });
    expect(() =>
      noticesText("2.0.0", owners(files, parseDpkgS(dpkg), exists), noText),
    ).toThrow(/no copyright file for ibus-gtk3/);
  });
});
