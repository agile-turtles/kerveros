// SPDX-License-Identifier: GPL-3.0-or-later
import { describe, it, expect } from "vitest";
import { csv_escape } from "@/components/SettingsExtras";

describe("csv_escape (audit log formula-injection guard)", () => {
  it("wraps every value in double quotes", () => {
    expect(csv_escape("hello")).toBe('"hello"');
  });

  it("escapes embedded double quotes by doubling them", () => {
    expect(csv_escape('she said "hi"')).toBe('"she said ""hi"""');
  });

  it("preserves embedded commas and newlines inside the quoted field", () => {
    expect(csv_escape("a,b\nc")).toBe('"a,b\nc"');
  });

  it.each(["=", "+", "-", "@", "\t", "\r"])(
    "neutralizes formula-prefix character %j by leading single quote",
    (prefix) => {
      const out = csv_escape(`${prefix}HYPERLINK("evil","x")`);
      expect(out.startsWith(`"'${prefix}`)).toBe(true);
    },
  );

  it("does not prefix a benign value that happens to contain '=' later", () => {
    expect(csv_escape("a=b")).toBe('"a=b"');
  });

  it("handles empty string", () => {
    expect(csv_escape("")).toBe('""');
  });
});
