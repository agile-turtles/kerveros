// SPDX-License-Identifier: GPL-3.0-or-later
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { check_lock_ttls } from "@/lib/lock-watchdog";
import type { FileInfo } from "@/lib/tauri";

// vitest defaults to a node environment, which has no localStorage. Stub a
// minimal in-memory implementation so the watchdog's idempotency check works.
const memory_storage = (() => {
  const store = new Map<string, string>();
  return {
    getItem: (k: string) => (store.has(k) ? store.get(k)! : null),
    setItem: (k: string, v: string) => {
      store.set(k, String(v));
    },
    removeItem: (k: string) => {
      store.delete(k);
    },
    clear: () => store.clear(),
    key: (i: number) => Array.from(store.keys())[i] ?? null,
    get length() {
      return store.size;
    },
  } as Storage;
})();
vi.stubGlobal("localStorage", memory_storage);

const f = (overrides: Partial<FileInfo>): FileInfo => ({
  file_id: overrides.file_id ?? "id-1",
  name: overrides.name ?? "doc.txt",
  folder: "",
  size: 1,
  uploaded_by: "tester",
  uploaded_at: "2026-01-01T00:00:00Z",
  version: 1,
  status: "Available",
  ...overrides,
});

// Mock the notification plugin so the watchdog doesn't try to actually send
// OS notifications in tests, and we can assert on what would have been sent.
const sent: { title: string; body: string }[] = [];

vi.mock("@tauri-apps/plugin-notification", () => ({
  isPermissionGranted: async () => true,
  requestPermission: async () => "granted",
  sendNotification: (n: { title: string; body: string }) => {
    sent.push(n);
  },
}));

describe("check_lock_ttls", () => {
  beforeEach(() => {
    sent.length = 0;
    localStorage.clear();
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-05-09T12:00:00Z"));
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  const my_lock = (overrides: Partial<FileInfo>) =>
    f({
      status: "LockedByYou",
      locked_by: "you",
      locked_at: "2026-05-09T11:30:00Z",
      lock_type: "timed",
      ...overrides,
    });

  it("notifies for a lock expiring in 15 minutes", async () => {
    await check_lock_ttls([
      my_lock({
        file_id: "x",
        name: "report.pdf",
        expires_at: "2026-05-09T12:15:00Z",
      }),
    ]);
    expect(sent).toHaveLength(1);
    expect(sent[0].title).toMatch(/expir/i);
    expect(sent[0].body).toContain("report.pdf");
  });

  it("does NOT notify for locks expiring beyond the warning window", async () => {
    await check_lock_ttls([
      my_lock({
        file_id: "x",
        expires_at: "2026-05-09T13:00:00Z", // 1 hour out
      }),
    ]);
    expect(sent).toHaveLength(0);
  });

  it("does NOT notify for already-expired locks", async () => {
    await check_lock_ttls([
      my_lock({
        file_id: "x",
        expires_at: "2026-05-09T11:00:00Z", // expired
      }),
    ]);
    expect(sent).toHaveLength(0);
  });

  it("does NOT notify for someone else's locks", async () => {
    await check_lock_ttls([
      f({
        status: "LockedByOther",
        locked_by: "alice",
        locked_at: "2026-05-09T11:30:00Z",
        expires_at: "2026-05-09T12:15:00Z",
        lock_type: "timed",
      }),
    ]);
    expect(sent).toHaveLength(0);
  });

  it("does NOT notify for indefinite locks (no expiry)", async () => {
    await check_lock_ttls([
      my_lock({
        file_id: "x",
        lock_type: "indefinite",
        expires_at: undefined,
      }),
    ]);
    expect(sent).toHaveLength(0);
  });

  it("notifies once per lock instance — second call is silent", async () => {
    const file = my_lock({
      file_id: "x",
      name: "tax.xlsx",
      expires_at: "2026-05-09T12:15:00Z",
    });
    await check_lock_ttls([file]);
    await check_lock_ttls([file]);
    expect(sent).toHaveLength(1);
  });

  it("re-notifies if the user re-locks the same file (different locked_at)", async () => {
    await check_lock_ttls([
      my_lock({
        file_id: "x",
        locked_at: "2026-05-09T11:30:00Z",
        expires_at: "2026-05-09T12:15:00Z",
      }),
    ]);
    await check_lock_ttls([
      my_lock({
        file_id: "x",
        locked_at: "2026-05-09T11:50:00Z",
        expires_at: "2026-05-09T12:25:00Z",
      }),
    ]);
    expect(sent).toHaveLength(2);
  });

  it("handles empty file lists without crashing", async () => {
    await check_lock_ttls([]);
    expect(sent).toHaveLength(0);
  });

  it("prunes localStorage keys for locks that are no longer active", async () => {
    // Notify on the current lock so a key is written.
    await check_lock_ttls([
      my_lock({
        file_id: "x",
        locked_at: "2026-05-09T11:30:00Z",
        expires_at: "2026-05-09T12:15:00Z",
      }),
    ]);
    const k = "kerveros.notified.x@2026-05-09T11:30:00Z";
    expect(localStorage.getItem(k)).not.toBeNull();

    // Lock is now released — file becomes Available. The next tick must drop
    // the orphan key so localStorage doesn't grow without bound.
    await check_lock_ttls([f({ file_id: "x", status: "Available" })]);
    expect(localStorage.getItem(k)).toBeNull();
  });

  it("does NOT prune the key while the same lock instance is still active", async () => {
    const file = my_lock({
      file_id: "x",
      locked_at: "2026-05-09T11:30:00Z",
      expires_at: "2026-05-09T12:15:00Z",
    });
    await check_lock_ttls([file]);
    const k = "kerveros.notified.x@2026-05-09T11:30:00Z";
    expect(localStorage.getItem(k)).not.toBeNull();
    await check_lock_ttls([file]);
    expect(localStorage.getItem(k)).not.toBeNull();
  });
});
