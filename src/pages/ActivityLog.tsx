// SPDX-License-Identifier: GPL-3.0-or-later
import { Badge } from "@/components/ui/badge";
import type { LockHistoryEntry } from "@/lib/tauri";
import { format_datetime } from "@/lib/intl-time";

interface ActivityLogProps {
  entries: LockHistoryEntry[];
  fileName?: string;
}

function actionLabel(action: LockHistoryEntry["action"]): string {
  switch (action) {
    case "locked":
      return "Started editing";
    case "unlocked":
      return "Released";
    case "force_unlocked":
      return "Lock broken";
  }
}

function actionVariant(
  action: LockHistoryEntry["action"],
): "default" | "outline" | "destructive" {
  switch (action) {
    case "locked":
      return "default";
    case "unlocked":
      return "outline";
    case "force_unlocked":
      return "destructive";
  }
}

function formatTimestamp(iso: string): string {
  return format_datetime(iso) || iso;
}

export function ActivityLog({ entries, fileName }: ActivityLogProps) {
  if (entries.length === 0) {
    return (
      <div className="flex items-center justify-center py-12 text-muted-foreground">
        No activity yet.
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-2">
      {entries.map((entry, idx) => (
        <div
          key={`${entry.file_id}-${entry.at}-${idx}`}
          className="flex items-start gap-3 rounded-lg border px-4 py-3"
        >
          <Badge variant={actionVariant(entry.action)}>
            {actionLabel(entry.action)}
          </Badge>
          <div className="flex flex-col gap-0.5 min-w-0 text-sm">
            <span>
              <span className="font-medium">{entry.by}</span>{" "}
              <span className="text-muted-foreground">
                on {fileName ?? entry.file_id}
              </span>
            </span>
            <span className="text-xs text-muted-foreground">
              {formatTimestamp(entry.at)}
            </span>
            {entry.reason && (
              <span className="text-xs text-muted-foreground italic">
                Reason: {entry.reason}
              </span>
            )}
          </div>
        </div>
      ))}
    </div>
  );
}
