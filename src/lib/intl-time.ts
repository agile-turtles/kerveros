// SPDX-License-Identifier: GPL-3.0-or-later
/**
 * Locale-aware time formatting helpers. Uses `navigator.language` so a Greek
 * user gets "πριν από 2 ημέρες", a German user "vor 2 Tagen", etc.
 */

// In a Tauri webview navigator.language can return "" before the webview is
// fully initialized. The formatter cache keys on the *current* locale so a
// late locale-resolution doesn't lock us into "en" for the rest of the
// session.
function current_locale(): string {
  return (typeof navigator !== "undefined" && navigator.language) || "en";
}

const _rtf_cache = new Map<string, Intl.RelativeTimeFormat>();
function rtf(): Intl.RelativeTimeFormat {
  const loc = current_locale();
  const cached = _rtf_cache.get(loc);
  if (cached) return cached;
  let f: Intl.RelativeTimeFormat;
  try {
    f = new Intl.RelativeTimeFormat(loc, { numeric: "auto" });
  } catch {
    f = new Intl.RelativeTimeFormat("en", { numeric: "auto" });
  }
  _rtf_cache.set(loc, f);
  return f;
}

const _date_fmt_cache = new Map<string, Intl.DateTimeFormat>();
function date_fmt(): Intl.DateTimeFormat {
  const loc = current_locale();
  const cached = _date_fmt_cache.get(loc);
  if (cached) return cached;
  let f: Intl.DateTimeFormat;
  try {
    f = new Intl.DateTimeFormat(loc, {
      year: "numeric",
      month: "short",
      day: "numeric",
    });
  } catch {
    f = new Intl.DateTimeFormat("en", {
      year: "numeric",
      month: "short",
      day: "numeric",
    });
  }
  _date_fmt_cache.set(loc, f);
  return f;
}

const _datetime_fmt_cache = new Map<string, Intl.DateTimeFormat>();
function datetime_fmt(): Intl.DateTimeFormat {
  const loc = current_locale();
  const cached = _datetime_fmt_cache.get(loc);
  if (cached) return cached;
  let f: Intl.DateTimeFormat;
  try {
    f = new Intl.DateTimeFormat(loc, {
      year: "numeric",
      month: "short",
      day: "numeric",
      hour: "numeric",
      minute: "2-digit",
    });
  } catch {
    f = new Intl.DateTimeFormat("en", {
      year: "numeric",
      month: "short",
      day: "numeric",
      hour: "numeric",
      minute: "2-digit",
    });
  }
  _datetime_fmt_cache.set(loc, f);
  return f;
}

/**
 * "5 minutes ago", "yesterday", "Mar 12" — locale-aware. Falls back to the
 * absolute date once the relative form gets noisy (>7 days back).
 */
export function format_relative_time(iso: string): string {
  try {
    const date = new Date(iso);
    if (Number.isNaN(date.getTime())) return "";
    // Times come from teammates' clocks; one that runs ahead must not read
    // "in 2 minutes" for something that already happened.
    const diff_ms = Math.min(0, date.getTime() - Date.now());
    const diff_secs = Math.round(diff_ms / 1000);
    const abs = Math.abs(diff_secs);

    if (abs < 60) return rtf().format(diff_secs, "second");
    if (abs < 3600) return rtf().format(Math.round(diff_secs / 60), "minute");
    if (abs < 86400) return rtf().format(Math.round(diff_secs / 3600), "hour");
    if (abs < 86400 * 7)
      return rtf().format(Math.round(diff_secs / 86400), "day");
    return date_fmt().format(date);
  } catch {
    return "";
  }
}

/** Locale-aware short date — for tooltips and table cells. */
export function format_date(iso: string): string {
  try {
    const date = new Date(iso);
    if (Number.isNaN(date.getTime())) return "";
    return date_fmt().format(date);
  } catch {
    return "";
  }
}

/** Locale-aware date + time — for hover tooltips on relative times. */
export function format_datetime(iso: string): string {
  try {
    const date = new Date(iso);
    if (Number.isNaN(date.getTime())) return "";
    return datetime_fmt().format(date);
  } catch {
    return "";
  }
}
