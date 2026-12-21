// SPDX-License-Identifier: GPL-3.0-or-later
export interface Strength {
  score: 0 | 1 | 2 | 3;
  label: string;
  color_class: string;
}

// NOTE: this scoring is character-class biased and under-rewards long-but-low-
// variety passphrases like the canonical "correct horse battery staple". A
// diceware-style passphrase with 4-5 random words is genuinely strong yet
// scores only "Fair" here. Worth revisiting with an entropy-based estimator
// (zxcvbn-style) once we have time. For now, the UX nudge is acceptable: it
// pushes users toward symbol/digit variety, which doesn't hurt.

export function score_passphrase(pw: string): Strength {
  if (pw.length < 8) {
    return {
      score: 0,
      label: "Too short (min 8)",
      color_class: "bg-destructive",
    };
  }
  let variety = 0;
  if (/[a-z]/.test(pw)) variety++;
  if (/[A-Z]/.test(pw)) variety++;
  if (/[0-9]/.test(pw)) variety++;
  if (/[^a-zA-Z0-9]/.test(pw)) variety++;
  const length_bonus = pw.length >= 16 ? 2 : pw.length >= 12 ? 1 : 0;
  const total = variety + length_bonus;
  if (total <= 2) {
    return {
      score: 1,
      label: "Weak — add length or variety",
      color_class: "bg-destructive",
    };
  }
  if (total <= 4) {
    return {
      score: 2,
      label: "Fair — meets minimum",
      color_class: "bg-accent",
    };
  }
  return { score: 3, label: "Strong", color_class: "bg-green-600" };
}
