// SPDX-License-Identifier: GPL-3.0-or-later
import {
  isPermissionGranted,
  requestPermission,
  sendNotification,
} from "@tauri-apps/plugin-notification";
import type { FileInfo } from "@/lib/tauri";

/** Notify the user once per lock when a Timed lock you hold is about to expire. */

const NOTIFY_KEY_PREFIX = "kerveros.notified.";
const WARN_BEFORE_MS = 30 * 60 * 1000; // 30 minutes

function notify_key(file_id: string, locked_at: string): string {
  return `${NOTIFY_KEY_PREFIX}${file_id}@${locked_at}`;
}

let permission_promise: Promise<boolean> | null = null;
async function ensure_permission(): Promise<boolean> {
  if (permission_promise) return permission_promise;
  permission_promise = (async () => {
    if (await isPermissionGranted()) return true;
    return (await requestPermission()) === "granted";
  })();
  return permission_promise;
}

/**
 * Inspect the file list, find Timed locks held by the current user that
 * expire within `WARN_BEFORE_MS`, and fire a desktop notification once per
 * lock instance. Idempotent — calling it repeatedly with the same files is
 * safe. Also prunes localStorage entries for locks that no longer exist
 * (released, force-unlocked, expired) so the dedupe set doesn't grow without
 * bound over a long-running session.
 */
export async function check_lock_ttls(files: FileInfo[]): Promise<void> {
  const now = Date.now();

  // Prune notify-keys whose underlying lock instance is no longer active.
  // The set of valid keys for the current snapshot is "your timed locks +
  // their locked_at"; anything else is a release we can forget about.
  const live_keys = new Set<string>();
  for (const f of files) {
    if (
      f.status === "LockedByYou" &&
      f.locked_at &&
      (f.lock_type === "timed" || f.lock_type === "Timed")
    ) {
      live_keys.add(notify_key(f.file_id, f.locked_at));
    }
  }
  for (let i = localStorage.length - 1; i >= 0; i--) {
    const k = localStorage.key(i);
    if (!k || !k.startsWith(NOTIFY_KEY_PREFIX)) continue;
    if (!live_keys.has(k)) localStorage.removeItem(k);
  }

  const expiring = files.filter((f) => {
    if (f.status !== "LockedByYou") return false;
    if (!f.expires_at) return false;
    if (f.lock_type !== "timed" && f.lock_type !== "Timed") return false;
    const expires_ms = new Date(f.expires_at).getTime();
    if (Number.isNaN(expires_ms)) return false;
    const ms_left = expires_ms - now;
    return ms_left > 0 && ms_left <= WARN_BEFORE_MS;
  });
  if (expiring.length === 0) return;

  // Filter out files we've already notified about for this exact lock instance.
  const fresh = expiring.filter((f) => {
    if (!f.locked_at) return false;
    const k = notify_key(f.file_id, f.locked_at);
    return localStorage.getItem(k) == null;
  });
  if (fresh.length === 0) return;

  if (!(await ensure_permission())) return;

  for (const f of fresh) {
    const expires = f.expires_at ? new Date(f.expires_at) : null;
    const minutes = expires
      ? Math.max(1, Math.round((expires.getTime() - now) / 60000))
      : 30;
    try {
      // Await so a permission-revoked-mid-session error or OS suppression
      // surfaces as a thrown rejection. Mark as notified ONLY after the
      // send actually succeeds — otherwise a failed delivery would
      // permanently silence future warnings for this lock.
      await sendNotification({
        title: "Lock expiring soon",
        body: `Your lock on “${f.name}” expires in ${minutes} minute${minutes === 1 ? "" : "s"}. Check it in to keep your changes.`,
      });
      localStorage.setItem(notify_key(f.file_id, f.locked_at!), String(now));
    } catch {
      // Silently retry next tick.
    }
  }
}
