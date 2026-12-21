// SPDX-License-Identifier: GPL-3.0-or-later
import { beforeEach, describe, expect, it, vi } from "vitest";

// Regression guard for the Tauri v2 IPC argument-casing trap: individual
// command arguments are matched by camelCase key. If a wrapper sends
// snake_case keys for a command whose Rust params are all Option<_>, every
// key silently misses (deserializes as None) and the command becomes a
// success-reporting no-op. That exact bug shipped in updateConfig — Settings
// saves did nothing.
const invoke = vi.fn().mockResolvedValue(undefined);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invoke(...args),
}));

import { api } from "@/lib/tauri";

beforeEach(() => {
  invoke.mockClear();
});

describe("api.updateConfig", () => {
  it("sends camelCase argument keys over IPC", async () => {
    await api.updateConfig({
      displayName: "alice",
      defaultLockType: "timed",
      defaultTtlHours: 4,
      workspaceDir: "/tmp/ws",
    });
    expect(invoke).toHaveBeenCalledWith("update_config", {
      displayName: "alice",
      defaultLockType: "timed",
      defaultTtlHours: 4,
      workspaceDir: "/tmp/ws",
    });
    const [, payload] = invoke.mock.calls[0] as [string, Record<string, unknown>];
    for (const key of Object.keys(payload)) {
      expect(key).not.toMatch(/_/);
    }
  });
});

describe("other multi-arg commands", () => {
  it("cleanupStaleLocks sends camelCase keys", async () => {
    await api.cleanupStaleLocks({
      maxIndefiniteAgeDays: 30,
      maxExpiredGraceHours: 24,
    });
    expect(invoke).toHaveBeenCalledWith("cleanup_stale_locks", {
      maxIndefiniteAgeDays: 30,
      maxExpiredGraceHours: 24,
    });
  });

  it("checkoutFile sends camelCase keys", async () => {
    await api.checkoutFile("abc123", "timed");
    expect(invoke).toHaveBeenCalledWith("checkout_file", {
      fileId: "abc123",
      lockType: "timed",
    });
  });

  it("checkinFile sends only the camelCase fileId", async () => {
    await api.checkinFile("abc123");
    expect(invoke).toHaveBeenCalledWith("checkin_file", { fileId: "abc123" });
  });

  it("setupBucket keeps snake_case fields inside the struct payload", async () => {
    // The single `params` argument maps to a serde struct — its FIELDS are
    // snake_case (serde default), only the top-level key is camelCase.
    const params = {
      endpoint: "https://s3.example",
      bucket: "b",
      access_key: "ak",
      secret_key: "sk",
      region: "auto",
      passphrase: "pw",
      display_name: "alice",
      default_lock_type: "timed",
      default_ttl_hours: 2,
    };
    await api.setupBucket(params);
    expect(invoke).toHaveBeenCalledWith("setup_bucket", { params });
  });
});
