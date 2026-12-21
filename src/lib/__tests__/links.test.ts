// SPDX-License-Identifier: GPL-3.0-or-later
// D8: the shell plugin may open only the pages the app links to.

import { describe, expect, it } from "vitest";
import conf from "../../../src-tauri/tauri.conf.json";
import { LICENSE_URL, PRIVACY_URL, SOURCE_URL } from "../links";
import { PROVIDERS } from "../providers";

// The plugin wraps the configured regex in ^...$.
const allowed = new RegExp(`^${conf.plugins.shell.open}$`);

describe("shell open scope", () => {
  it("allows every page the app opens", () => {
    const urls = [
      SOURCE_URL,
      LICENSE_URL,
      PRIVACY_URL,
      ...PROVIDERS.map((p) => p.signup_url).filter(Boolean),
    ];
    expect(urls.length).toBeGreaterThan(5);
    for (const url of urls) expect(allowed.test(url), url).toBe(true);
  });

  it("refuses other pages, schemes and flags", () => {
    for (const url of [
      "https://evil.example/",
      "http://kerveros.agileturtles.gr/",
      "https://kerveros.agileturtles.gr.evil.example/",
      "https://github.com/agile-turtles/kerveros.evil.example",
      "https://github.com/someone-else/kerveros",
      "https://min.io.evil.example/x",
      "https://kerveros.agileturtles.gr/a b",
      // No dot segments, plain or percent-encoded: the browser resolves
      // them, so they would leave the allowed path.
      "https://github.com/agile-turtles/kerveros/./../x",
      "https://github.com/agile-turtles/kerveros/%2e%2e/%2E%2E/x/y",
      "https://github.com/agile-turtles/kerveros#/../../x",
      "file:///etc/passwd",
      "mailto:someone@example.com",
      "--enable-debugging",
    ]) {
      expect(allowed.test(url), url).toBe(false);
    }
  });

  it("has no wide permissions or hosts", () => {
    expect(conf.app.security.csp).not.toMatch(/github/);
  });
});
