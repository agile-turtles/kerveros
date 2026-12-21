// SPDX-License-Identifier: GPL-3.0-or-later
import { useState, useEffect } from "react";

interface SyncIndicatorProps {
  lastSyncedAt: Date | null;
  isSyncing: boolean;
  syncFailed?: boolean;
}

function formatTimeSince(date: Date): string {
  const now = Date.now();
  const diffMs = now - date.getTime();
  const diffSeconds = Math.floor(diffMs / 1000);

  if (diffSeconds < 60) {
    return `Synced ${diffSeconds}s ago`;
  }

  const diffMinutes = Math.floor(diffSeconds / 60);
  if (diffMinutes < 60) {
    return `Synced ${diffMinutes}m ago`;
  }

  const diffHours = Math.floor(diffMinutes / 60);
  return `Synced ${diffHours}h ago`;
}

export function SyncIndicator({
  lastSyncedAt,
  isSyncing,
  syncFailed,
}: SyncIndicatorProps) {
  const [, tick] = useState(0);

  useEffect(() => {
    if (!lastSyncedAt || isSyncing) return;
    const id = setInterval(() => tick((n) => n + 1), 1000);
    return () => clearInterval(id);
  }, [lastSyncedAt, isSyncing]);

  if (isSyncing) {
    return (
      <span className="inline-flex items-center gap-1.5 text-xs text-muted-foreground animate-pulse">
        <span className="size-2 rounded-full bg-amber-500" />
        Syncing...
      </span>
    );
  }

  if (!lastSyncedAt) {
    return <span className="text-xs text-muted-foreground">Not synced</span>;
  }

  return (
    <span
      className="inline-flex items-center gap-1.5 text-xs text-muted-foreground"
      title={syncFailed ? "Last sync failed — data may be stale" : undefined}
    >
      <span
        className={`size-2 rounded-full ${syncFailed ? "bg-red-500" : "bg-emerald-500"}`}
      />
      {formatTimeSince(lastSyncedAt)}
    </span>
  );
}
