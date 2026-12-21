// SPDX-License-Identifier: GPL-3.0-or-later
import type { FileInfo } from "@/lib/tauri";

export type SortKey = "name" | "size" | "date" | "status";

const STATUS_ORDER: Record<string, number> = {
  LockedByYou: 0,
  LockedByOther: 1,
  LockedExpired: 2,
  Available: 3,
};

// Map a possibly-malformed ISO timestamp to a sortable number. Bad inputs
// fall to the bottom of a descending sort (treated as the oldest possible
// date) so the sort comparator never returns NaN — NaN comparisons are
// treated as "equal" and produce undefined order.
function date_for_sort(s: string | undefined): number {
  if (!s) return 0;
  const t = new Date(s).getTime();
  return Number.isNaN(t) ? 0 : t;
}

export function sort_files(files: FileInfo[], key: SortKey): FileInfo[] {
  return [...files].sort((a, b) => {
    switch (key) {
      case "name":
        return a.name.localeCompare(b.name);
      case "size":
        return b.size - a.size;
      case "date":
        return date_for_sort(b.uploaded_at) - date_for_sort(a.uploaded_at);
      case "status":
        return (STATUS_ORDER[a.status] ?? 9) - (STATUS_ORDER[b.status] ?? 9);
    }
  });
}

/**
 * Map a raw IPC error string to a user-friendly message. Rules match only
 * the fixed prefixes the Rust side writes (`#[error(...)]` in s3.rs,
 * sync.rs, config.rs, locks.rs), never words anywhere in the text: error
 * texts quote file names, and a file called "Invoice-503.pdf" or "Login
 * credentials.docx" must not turn into a network or key error. Anything
 * else, integrity errors included, comes through as written.
 */
export function friendly_error(e: unknown): string {
  let msg = e instanceof Error ? e.message : String(e);
  for (const wrapper of ["S3 error: ", "Lock error: "]) {
    if (msg.startsWith(wrapper)) msg = msg.slice(wrapper.length);
  }
  const S3 = "S3 operation failed: ";
  if (msg.startsWith(S3)) {
    const detail = msg.slice(S3.length);
    if (detail.startsWith("Connection failed:"))
      return "Could not reach the storage provider. Check your internet connection and the endpoint URL.";
    if (detail.startsWith("Connection timed out"))
      return "The storage provider did not answer in time. Check your network and the endpoint URL.";
    const http = /^HTTP (\d{3}) — ([\s\S]*)$/.exec(detail);
    if (http) {
      const status = Number(http[1]);
      if (status === 403)
        return "Access denied: the storage keys are wrong or have no permission for this bucket.";
      if (status === 429 || status === 500 || status === 502 || status === 503)
        return "The storage provider is busy. Try again in a few seconds.";
      return `The storage provider refused the request (HTTP ${status}): ${http[2]}`;
    }
    return detail;
  }
  if (msg.startsWith("Keychain error: "))
    return "Could not read the system keychain. Unlock it and try again.";
  if (msg.startsWith("Manifest rollback:"))
    return "The file list in the bucket is older than the one this computer saw last. Someone may have put back an old copy of the bucket. Kerveros changes nothing until the newer list returns or you accept this one.";
  if (msg.startsWith("Manifest could not be decrypted"))
    return "The file list cannot be decrypted: the passphrase is wrong, or the workspace data is damaged.";
  return msg;
}

/**
 * Pull the lock-holder name out of a "File is locked by Alice (until …)"
 * error message. Returns null when the message doesn't match the locking
 * format, e.g. for credentials / network / decryption errors.
 */
export function parse_lock_holder(msg: string): string | null {
  // The backend emits one of:
  //   "File is locked by <name> since <date>"           (LockError::AlreadyLocked)
  //   "File is locked by <name> (race condition)"       (sync.rs:1362)
  //
  // The naive [^()]+? class breaks display names that contain parens (e.g.
  // "Alice (Acme)") because it stops at the first '('. Anchor on the literal
  // separators the backend actually uses so a name with embedded parens is
  // preserved verbatim.
  const m = /File is locked by (.+?)(?:\s+since\s|\s+\(race\b|$)/i.exec(msg);
  if (!m) return null;
  const name = m[1].trim();
  return name.length > 0 ? name : null;
}
