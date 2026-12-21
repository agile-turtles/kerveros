// SPDX-License-Identifier: GPL-3.0-or-later
// Regression tests for the pure-logic defects of the 2026-12-20 audit, each
// asserting the correct behaviour.
import { describe, it, expect, vi } from "vitest";
import { friendly_error, parse_lock_holder } from "@/lib/file-helpers";
import type { FileInfo } from "@/lib/tauri";

const store = new Map<string, string>();
vi.stubGlobal("localStorage", {
  getItem: (k: string) => store.get(k) ?? null,
  setItem: (k: string, v: string) => void store.set(k, v),
  removeItem: (k: string) => void store.delete(k),
  key: (i: number) => Array.from(store.keys())[i] ?? null,
  get length() {
    return store.size;
  },
});
const sent: unknown[] = [];
vi.mock("@tauri-apps/plugin-notification", () => ({
  isPermissionGranted: async () => true,
  requestPermission: async () => "granted",
  sendNotification: (n: unknown) => void sent.push(n),
}));

describe("B12: friendly_error keeps errors that only mention a file name", () => {
  const cases: string[] = [
    "A file named 'Login credentials.docx' already exists in the root folder. Rename it before uploading.",
    "Integrity check failed for 'dns-zone-export.txt': the file's content does not match",
    "File not found: 5a503b0c1d2e",
    "Upload of 'Timeout-notice.pdf' failed: 'NetworkError-report.txt' is a folder, not a file",
  ];
  for (const raw of cases) {
    it(raw.slice(0, 40), () => {
      expect(friendly_error(raw)).toBe(raw);
      expect(friendly_error(`S3 error: ${raw}`)).toBe(raw);
    });
  }
});

describe("B18: 'Wait & retry' reads the real held-lock message", () => {
  it("finds the holder in what checkout returns", () => {
    // sync.rs acquire_file_lock: format!("File is locked by {}", locked_by)
    expect(
      parse_lock_holder(friendly_error("S3 error: File is locked by Nikos")),
    ).toBe("Nikos");
    expect(
      parse_lock_holder(
        "Lock error: File is locked by Νίκος Π. since 2026-12-21T09:00:00Z",
      ),
    ).toBe("Νίκος Π.");
  });
});

describe("the lock-expiry watchdog with the wire shape Rust sends", () => {
  it("notifies 10 minutes before a timed lock expires", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-12-20T12:00:00Z"));
    const { check_lock_ttls } = await import("@/lib/lock-watchdog");
    // sync.rs FileStatus::LockedByYou { locked_at, expires_at, lock_type, expired }
    const wire = {
      file_id: "abc",
      name: "contract.docx",
      folder: "",
      size: 1,
      uploaded_by: "Alice",
      uploaded_at: "2026-12-20T09:00:00Z",
      version: 1,
      status: "LockedByYou",
      locked_at: "2026-12-20T10:10:00+00:00",
      expires_at: "2026-12-20T12:10:00+00:00",
      lock_type: "Timed",
      expired: false,
    } as FileInfo;
    await check_lock_ttls([wire]);
    expect(sent).toHaveLength(1);
    vi.useRealTimers();
  });
});
