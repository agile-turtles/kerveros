// SPDX-License-Identifier: GPL-3.0-or-later
import { describe, it, expect } from "vitest";
import {
  sort_files,
  friendly_error,
  parse_lock_holder,
} from "@/lib/file-helpers";
import type { FileInfo } from "@/lib/tauri";

const f = (overrides: Partial<FileInfo>): FileInfo => ({
  file_id: "id-" + Math.random(),
  name: "file",
  folder: "",
  size: 0,
  uploaded_by: "tester",
  uploaded_at: "2026-01-01T00:00:00Z",
  version: 1,
  status: "Available",
  ...overrides,
});

describe("sort_files", () => {
  it("sorts by name alphabetically", () => {
    const files = [
      f({ name: "charlie" }),
      f({ name: "alice" }),
      f({ name: "bob" }),
    ];
    const sorted = sort_files(files, "name").map((x) => x.name);
    expect(sorted).toEqual(["alice", "bob", "charlie"]);
  });

  it("sorts by size descending", () => {
    const files = [f({ size: 100 }), f({ size: 1000 }), f({ size: 50 })];
    const sorted = sort_files(files, "size").map((x) => x.size);
    expect(sorted).toEqual([1000, 100, 50]);
  });

  it("sorts by date descending (newest first)", () => {
    const files = [
      f({ uploaded_at: "2026-01-01T00:00:00Z", name: "old" }),
      f({ uploaded_at: "2026-06-01T00:00:00Z", name: "new" }),
      f({ uploaded_at: "2026-03-01T00:00:00Z", name: "mid" }),
    ];
    expect(sort_files(files, "date").map((x) => x.name)).toEqual([
      "new",
      "mid",
      "old",
    ]);
  });

  it("sorts by status (yours first, then others, expired, available)", () => {
    const files = [
      f({ status: "Available", name: "a" }),
      f({ status: "LockedByYou", name: "b" }),
      f({ status: "LockedByOther", name: "c" }),
      f({ status: "LockedExpired", name: "d" }),
    ];
    expect(sort_files(files, "status").map((x) => x.name)).toEqual([
      "b",
      "c",
      "d",
      "a",
    ]);
  });

  it("does not mutate input array", () => {
    const files = [f({ name: "z" }), f({ name: "a" })];
    sort_files(files, "name");
    expect(files.map((x) => x.name)).toEqual(["z", "a"]);
  });

  it("sorts by date with malformed timestamps treated as oldest", () => {
    // Bad uploaded_at would otherwise produce NaN in the comparator and
    // leave the order undefined. Confirm valid dates land first and the
    // bad-date entry sinks deterministically.
    const files = [
      f({ uploaded_at: "not-a-date", name: "broken" }),
      f({ uploaded_at: "2026-06-01T00:00:00Z", name: "new" }),
      f({ uploaded_at: "", name: "empty" }),
      f({ uploaded_at: "2026-03-01T00:00:00Z", name: "mid" }),
    ];
    const sorted = sort_files(files, "date").map((x) => x.name);
    expect(sorted.slice(0, 2)).toEqual(["new", "mid"]);
    expect(sorted.slice(2).sort()).toEqual(["broken", "empty"]);
  });
});

describe("friendly_error", () => {
  it("explains a manifest rollback (F1)", () => {
    const msg = friendly_error(
      "Manifest rollback: the bucket's file list is at revision 3, but this computer already saw revision 5. Kerveros changes nothing until this is resolved.",
    );
    expect(msg).toMatch(/older than the one this computer saw last/);
    expect(msg).not.toMatch(/revision/);
  });

  it("translates the manifest decryption error", () => {
    expect(
      friendly_error(
        new Error(
          "Manifest could not be decrypted. This may mean the passphrase is wrong or the data is corrupted.",
        ),
      ),
    ).toContain("passphrase is wrong");
  });

  it("translates S3 connection, timeout and HTTP errors by prefix", () => {
    expect(
      friendly_error(
        'S3 error: S3 operation failed: Connection failed: DispatchFailure(ConnectorError { kind: Io, source: hyper_util::client::legacy::Error(Connect, ConnectError("dns error")) })',
      ),
    ).toBe(
      "Could not reach the storage provider. Check your internet connection and the endpoint URL.",
    );
    expect(
      friendly_error(
        "S3 operation failed: Connection timed out. Check your network and endpoint URL.",
      ),
    ).toContain("did not answer in time");
    expect(
      friendly_error(
        "S3 error: S3 operation failed: HTTP 403 — Access denied. Check that your access key and secret key are correct.",
      ),
    ).toContain("Access denied");
    expect(
      friendly_error(
        "S3 operation failed: HTTP 503 — Storage service temporarily unavailable. Please try again.",
      ),
    ).toContain("busy");
  });

  it("strips the 'S3 error: ' prefix from unknown messages", () => {
    expect(friendly_error(new Error("S3 error: weirdness"))).toBe("weirdness");
  });

  it("falls through unknown messages unchanged", () => {
    expect(friendly_error(new Error("something exotic"))).toBe(
      "something exotic",
    );
  });

  it("handles non-Error values without crashing", () => {
    expect(friendly_error("plain string")).toBe("plain string");
    expect(friendly_error(42)).toBe("42");
    expect(friendly_error(null)).toBe("null");
  });
});

describe("parse_lock_holder", () => {
  it("extracts the holder name from a typical `since <date>` message", () => {
    expect(
      parse_lock_holder("File is locked by Alice since 2026-05-09T12:00:00Z"),
    ).toBe("Alice");
  });

  it("handles the `(race condition)` variant", () => {
    expect(parse_lock_holder("File is locked by Bob (race condition)")).toBe(
      "Bob",
    );
  });

  it("handles messages without a trailing clause", () => {
    expect(parse_lock_holder("File is locked by Bob")).toBe("Bob");
  });

  it("handles multi-word names", () => {
    expect(
      parse_lock_holder(
        "File is locked by Dr. Papadopoulos since 2026-05-09T12:00:00Z",
      ),
    ).toBe("Dr. Papadopoulos");
  });

  it("handles display names that contain parentheses", () => {
    // The naive [^()] character class would truncate "Alice (Acme)" to "Alice".
    expect(
      parse_lock_holder(
        "File is locked by Alice (Acme) since 2026-05-09T12:00:00Z",
      ),
    ).toBe("Alice (Acme)");
  });

  it("returns null for unrelated messages", () => {
    expect(parse_lock_holder("Network error")).toBeNull();
    expect(parse_lock_holder("")).toBeNull();
    expect(parse_lock_holder("Wrong passphrase")).toBeNull();
  });
});
