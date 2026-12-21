// SPDX-License-Identifier: GPL-3.0-or-later
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import {
  format_relative_time,
  format_date,
  format_datetime,
} from "@/lib/intl-time";

describe("format_relative_time", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-05-09T12:00:00Z"));
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("formats seconds-old timestamps as 'now' / 'in N seconds'", () => {
    const now_ish = new Date("2026-05-09T12:00:00Z").toISOString();
    const out = format_relative_time(now_ish);
    expect(out.length).toBeGreaterThan(0);
    expect(out.toLowerCase()).not.toContain("nan");
  });

  it("formats minutes-old", () => {
    const five_min_ago = new Date("2026-05-09T11:55:00Z").toISOString();
    expect(format_relative_time(five_min_ago)).toMatch(/min|μ/i);
  });

  it("formats day-old", () => {
    const one_day_ago = new Date("2026-05-08T12:00:00Z").toISOString();
    expect(format_relative_time(one_day_ago).toLowerCase()).toMatch(
      /yesterday|day|ημ/,
    );
  });

  it("falls back to absolute date past 7 days", () => {
    const old = new Date("2026-04-01T12:00:00Z").toISOString();
    const out = format_relative_time(old);
    // Should look like a date, not a relative phrase.
    expect(out).toMatch(/\d/);
    expect(out.toLowerCase()).not.toMatch(/^in /);
  });

  it("returns empty string on unparseable input", () => {
    expect(format_relative_time("not-a-date")).toBe("");
    expect(format_relative_time("")).toBe("");
  });
});

describe("format_date / format_datetime", () => {
  it("returns a non-empty string for valid input", () => {
    expect(format_date("2026-01-15T10:30:00Z").length).toBeGreaterThan(0);
    expect(format_datetime("2026-01-15T10:30:00Z").length).toBeGreaterThan(0);
  });

  it("returns empty string for unparseable input", () => {
    expect(format_date("garbage")).toBe("");
    expect(format_datetime("garbage")).toBe("");
  });
});
