// SPDX-License-Identifier: GPL-3.0-or-later
/**
 * Have I Been Pwned password check using k-anonymity.
 * Hashes the passphrase with SHA-1, sends only the first 5 hex chars to the
 * API, scans the returned ranges for the matching suffix. The full hash never
 * leaves the device. The setup wizard calls this once, on Continue: a check
 * per typing pause sent enough prefixes to narrow the passphrase down.
 *
 * Returns the breach count, or 0 if not found, or null on network error,
 * abort or timeout. Network errors are silent — this is a quality-of-life
 * check, and a network that drops the request must not hold up Continue.
 */
export const BREACH_CHECK_TIMEOUT_MS = 8000;

export async function check_passphrase_breached(
  passphrase: string,
  signal?: AbortSignal,
): Promise<number | null> {
  if (!passphrase || passphrase.length < 4) return 0;
  if (signal?.aborted) return null;
  // One controller for the caller's abort and the time limit (no
  // AbortSignal.any: older WebKitGTK builds lack it).
  const ctrl = new AbortController();
  const stop = () => ctrl.abort();
  const timer = setTimeout(stop, BREACH_CHECK_TIMEOUT_MS);
  signal?.addEventListener("abort", stop, { once: true });
  try {
    const enc = new TextEncoder().encode(passphrase);
    const buf = await crypto.subtle.digest("SHA-1", enc);
    const hex = Array.from(new Uint8Array(buf))
      .map((b) => b.toString(16).padStart(2, "0"))
      .join("")
      .toUpperCase();
    const prefix = hex.slice(0, 5);
    const suffix = hex.slice(5);
    const resp = await fetch(`https://api.pwnedpasswords.com/range/${prefix}`, {
      headers: { "Add-Padding": "true" },
      signal: ctrl.signal,
    });
    if (!resp.ok) return null;
    const text = await resp.text();
    for (const line of text.split(/\r?\n/)) {
      const [s, count] = line.split(":");
      if (s?.trim() === suffix) {
        const parsed = Number.parseInt(count?.trim() ?? "0", 10);
        // A non-numeric count is malformed (would be NaN, and NaN > 0 is
        // false, silently masking a breach). Treat as "unknown" — null
        // surfaces as "we couldn't check" rather than "all clear".
        return Number.isNaN(parsed) ? null : parsed;
      }
    }
    return 0;
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", stop);
  }
}
