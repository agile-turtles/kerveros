// SPDX-License-Identifier: GPL-3.0-or-later
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { BREACH_CHECK_TIMEOUT_MS, check_passphrase_breached } from "@/lib/hibp";

// The real HIBP endpoint returns lines like `<35-char-suffix>:<count>`. We
// stub fetch with a known suffix that matches the SHA-1 of "password" so we
// don't hit the network from CI.
const PASSWORD_SHA1 = "5BAA61E4C9B93F3F0682250B6CF8331B7EE68FD8";

describe("check_passphrase_breached", () => {
  let original_fetch: typeof fetch;

  beforeEach(() => {
    original_fetch = globalThis.fetch;
  });
  afterEach(() => {
    globalThis.fetch = original_fetch;
  });

  it("returns 0 for an empty / very short passphrase without making a request", async () => {
    let called = false;
    globalThis.fetch = vi.fn(async () => {
      called = true;
      return new Response("");
    }) as unknown as typeof fetch;

    expect(await check_passphrase_breached("")).toBe(0);
    expect(await check_passphrase_breached("abc")).toBe(0);
    expect(called).toBe(false);
  });

  it("returns the breach count when the suffix matches", async () => {
    const suffix = PASSWORD_SHA1.slice(5);
    globalThis.fetch = vi.fn(
      async () => new Response(`${suffix}:9999999\nABC123:5\n`),
    ) as unknown as typeof fetch;
    expect(await check_passphrase_breached("password")).toBe(9999999);
  });

  it("returns 0 when the suffix does not appear in the range", async () => {
    globalThis.fetch = vi.fn(
      async () => new Response("DEADBEEF:5\nCAFEBABE:10\n"),
    ) as unknown as typeof fetch;
    expect(await check_passphrase_breached("password")).toBe(0);
  });

  it("returns null on network error (silent fallback)", async () => {
    globalThis.fetch = vi.fn(async () => {
      throw new Error("offline");
    }) as unknown as typeof fetch;
    expect(await check_passphrase_breached("password")).toBeNull();
  });

  it("gives up after the time limit when the network drops the request (U19)", async () => {
    vi.useFakeTimers();
    try {
      // A request that never answers, and fails only when aborted.
      globalThis.fetch = vi.fn(
        (_url: unknown, init?: RequestInit) =>
          new Promise<Response>((_, reject) => {
            const fail = () =>
              reject(new DOMException("aborted", "AbortError"));
            // Like fetch: a signal aborted before the call fails at once.
            if (init?.signal?.aborted) fail();
            init?.signal?.addEventListener("abort", fail);
          }),
      ) as unknown as typeof fetch;
      const result = check_passphrase_breached("Clinic-Vault-2026");
      await vi.advanceTimersByTimeAsync(BREACH_CHECK_TIMEOUT_MS);
      expect(await result).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("returns null on non-OK response", async () => {
    globalThis.fetch = vi.fn(
      async () => new Response("err", { status: 500 }),
    ) as unknown as typeof fetch;
    expect(await check_passphrase_breached("password")).toBeNull();
  });
});
