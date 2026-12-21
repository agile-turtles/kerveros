// SPDX-License-Identifier: GPL-3.0-or-later
import { Badge } from "@/components/ui/badge";
import type { FileInfo } from "@/lib/tauri";

interface LockBadgeProps {
  status: FileInfo["status"];
  lockedBy?: string;
  isModified?: boolean;
  /** Your own lock passed its expiry; Save & Release still works. */
  expired?: boolean;
}

export function LockBadge({
  status,
  lockedBy,
  isModified,
  expired,
}: LockBadgeProps) {
  return (
    <div className="flex items-center gap-1.5 min-w-0">
      {status === "Available" && <Badge variant="outline">Available</Badge>}
      {status === "LockedByYou" && (
        <Badge variant="default">
          <span className="mr-1 inline-block size-2 rounded-full bg-emerald-400" />
          You are editing
        </Badge>
      )}
      {status === "LockedByYou" && expired && (
        <Badge
          variant="outline"
          title="Your lock expired. Save & Release still works until a teammate takes the file."
        >
          Lock expired
        </Badge>
      )}
      {status === "LockedByOther" && (
        <Badge
          variant="destructive"
          className="max-w-64 shrink"
          title={`Being edited by ${lockedBy ?? "someone"}`}
        >
          <span
            className="mr-1 inline-flex size-5 shrink-0 items-center justify-center rounded-full bg-amber-500 text-white"
            style={{ fontSize: "9px", fontWeight: 700 }}
          >
            {(lockedBy ?? "S").charAt(0).toUpperCase()}
          </span>
          <span className="truncate">
            Being edited by {lockedBy ?? "someone"}
          </span>
        </Badge>
      )}
      {status === "LockedExpired" && (
        <Badge
          variant="secondary"
          className="max-w-64 shrink"
          title={`Lock expired${lockedBy ? ` (${lockedBy})` : ""}`}
        >
          <span className="truncate">
            Lock expired{lockedBy ? ` (${lockedBy})` : ""}
          </span>
        </Badge>
      )}
      {isModified && (
        <Badge
          variant="outline"
          className="border-amber-500 text-amber-700 dark:text-amber-400"
        >
          Modified
        </Badge>
      )}
    </div>
  );
}
