// SPDX-License-Identifier: GPL-3.0-or-later
// Audit 2 (2026-12-21), frontend: proofs that run in CI. Each test asserts
// the correct behaviour.
import { afterEach, describe, expect, it, vi } from "vitest";
import { format_relative_time } from "@/lib/intl-time";

describe("U16: relative times never point into the future", () => {
  afterEach(() => vi.useRealTimers());

  // uploaded_at and locked_at come from the clock of the teammate's
  // computer. A clock two minutes fast made a fresh upload read "in 2
  // minutes" and a fresh lock "since in 2 minutes".
  it("shows a timestamp from a clock that runs ahead as now", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-12-21T10:00:00Z"));
    const now = format_relative_time("2026-12-21T10:00:00Z");
    expect(format_relative_time("2026-12-21T10:02:00Z")).toBe(now);
    expect(format_relative_time("2026-12-21T10:00:20Z")).toBe(now);
  });
});

describe("U17: the shell open scope keeps GitHub to the Kerveros repo", () => {
  // The plugin wraps the configured regex in ^...$ (tauri-plugin-shell
  // 2.6.0 lib.rs:186). "/.." segments pass the path class, and the browser
  // resolves them, so any github.com page opens.
  it("refuses a path that climbs out of the repo", async () => {
    const conf = (await import("../../../src-tauri/tauri.conf.json")).default;
    const allowed = new RegExp(`^${conf.plugins.shell.open}$`);
    const url =
      "https://github.com/agile-turtles/kerveros/../../someone-else/phish";
    expect(new URL(url).pathname).toBe("/someone-else/phish");
    expect(allowed.test(url)).toBe(false);
  });
});

describe("U18: scrub removes a whole path, spaces included", () => {
  // Latent: today no uncaught error carries such a text (handleCheckin
  // catches the check-in error below and only toasts it). sync.rs:1822
  // writes the kept path unquoted ("Your edits are kept at {}."), and file
  // and folder names often hold spaces. telemetry.rs:119 splits the same way.
  it("leaves no part of the file name", async () => {
    const { scrub } = await import("@/lib/telemetry");
    const out = scrub(
      "Cannot check in. Your edits are kept at /Users/maria/Kerveros/Lab results Papadopoulos.pdf.",
    );
    expect(out).not.toMatch(/Papadopoulos|results/);
  });
});
