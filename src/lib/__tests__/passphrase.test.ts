// SPDX-License-Identifier: GPL-3.0-or-later
import { describe, it, expect } from "vitest";
import { score_passphrase } from "@/lib/passphrase";

describe("score_passphrase", () => {
  it("scores empty as 0 (too short)", () => {
    expect(score_passphrase("").score).toBe(0);
    expect(score_passphrase("abc").score).toBe(0);
    expect(score_passphrase("1234567").score).toBe(0);
  });

  it("scores 8-char single-character-class as 1 (weak)", () => {
    expect(score_passphrase("abcdefgh").score).toBe(1);
    expect(score_passphrase("12345678").score).toBe(1);
  });

  it("scores 12-char mixed as 2 (fair)", () => {
    expect(score_passphrase("Abcdefgh1234").score).toBeGreaterThanOrEqual(2);
  });

  it("scores 16+ char with all classes as 3 (strong)", () => {
    expect(score_passphrase("Tr0ub4dor&3-and-then-some").score).toBe(3);
    expect(score_passphrase("MyP@ssw0rd-That-Is-Long").score).toBe(3);
  });

  it("does NOT call low-variety long passphrase 'strong'", () => {
    // Diceware-style — 29 chars, only lower + special. 2 classes + 2 length-bonus = 4 = Fair.
    expect(score_passphrase("correct horse battery staple!").score).toBe(2);
  });

  it("never returns out-of-bounds scores", () => {
    for (const pw of ["", "x", "Aa1!" + "x".repeat(50)]) {
      const s = score_passphrase(pw).score;
      expect([0, 1, 2, 3]).toContain(s);
    }
  });
});
