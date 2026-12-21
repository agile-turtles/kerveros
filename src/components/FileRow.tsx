// SPDX-License-Identifier: GPL-3.0-or-later
import {
  FileSpreadsheet,
  FileText,
  FileImage,
  FileVideo,
  FileAudio,
  FileArchive,
  FileCode,
  File,
  Folder,
  Loader2,
  MoreHorizontal,
  MoveRight,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
} from "@/components/ui/context-menu";
import { LockBadge } from "@/components/LockBadge";
import type { FileInfo } from "@/lib/tauri";
import {
  format_relative_time as formatRelativeTime,
  format_datetime,
} from "@/lib/intl-time";

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024)
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`;
}

// Re-export under the legacy camelCase name so existing imports keep working.
// New code should import directly from "@/lib/intl-time".
export { formatRelativeTime };

function fileIcon(name: string) {
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  let icon: React.ReactNode;
  let bg: string;

  if (["xlsx", "xls", "csv", "ods"].includes(ext)) {
    icon = (
      <FileSpreadsheet className="size-4 text-emerald-700 dark:text-emerald-400" />
    );
    bg = "bg-emerald-50 dark:bg-emerald-950";
  } else if (
    [
      "jpg",
      "jpeg",
      "png",
      "gif",
      "svg",
      "webp",
      "bmp",
      "tiff",
      "dicom",
      "heic",
    ].includes(ext)
  ) {
    icon = <FileImage className="size-4 text-pink-500" />;
    bg = "bg-pink-50 dark:bg-pink-950";
  } else if (["mp4", "mov", "avi", "mkv", "webm", "wmv"].includes(ext)) {
    icon = <FileVideo className="size-4 text-purple-500" />;
    bg = "bg-purple-50 dark:bg-purple-950";
  } else if (["mp3", "wav", "flac", "aac", "ogg", "m4a"].includes(ext)) {
    icon = <FileAudio className="size-4 text-orange-500" />;
    bg = "bg-orange-50 dark:bg-orange-950";
  } else if (["zip", "tar", "gz", "rar", "7z", "bz2"].includes(ext)) {
    icon = (
      <FileArchive className="size-4 text-amber-700 dark:text-amber-400" />
    );
    bg = "bg-amber-50 dark:bg-amber-950";
  } else if (["pdf"].includes(ext)) {
    icon = <FileText className="size-4 text-red-500" />;
    bg = "bg-red-50 dark:bg-red-950";
  } else if (["doc", "docx", "txt", "rtf", "md", "odt"].includes(ext)) {
    icon = <FileText className="size-4 text-blue-500" />;
    bg = "bg-blue-50 dark:bg-blue-950";
  } else if (
    [
      "js",
      "ts",
      "py",
      "rs",
      "go",
      "java",
      "c",
      "cpp",
      "h",
      "jsx",
      "tsx",
      "json",
      "yaml",
      "yml",
      "xml",
      "html",
      "css",
    ].includes(ext)
  ) {
    icon = <FileCode className="size-4 text-cyan-600" />;
    bg = "bg-cyan-50 dark:bg-cyan-950";
  } else {
    icon = <File className="size-4 text-muted-foreground" />;
    bg = "bg-gray-100 dark:bg-gray-800";
  }

  return (
    <div className={`flex size-7 items-center justify-center rounded-lg ${bg}`}>
      {icon}
    </div>
  );
}

export interface FileRowActions {
  /** No lock type: the default from Settings. */
  onCheckout: (fileId: string, lockType?: "timed" | "indefinite") => void;
  onCheckin: (fileId: string) => void;
  onCancelCheckout: (fileId: string) => void;
  onForceUnlock: (fileId: string) => void;
  onDownloadCopy: (fileId: string) => void;
  onMove: (fileId: string) => void;
  onDelete: (fileId: string) => void;
  onShowHistory: (fileId: string) => void;
}

interface FileRowProps {
  file: FileInfo;
  actions: FileRowActions;
  isBusy?: boolean;
  isModified?: boolean;
  searchQuery?: string;
  /** Show the file's folder (the All Files view). */
  showFolder?: boolean;
  /** The default lock type from Settings; the menu offers the other one. */
  defaultLockType?: string;
}

function HighlightedName({ name, query }: { name: string; query?: string }) {
  if (!query) return <>{name}</>;
  const idx = name.toLowerCase().indexOf(query.toLowerCase());
  if (idx === -1) return <>{name}</>;
  return (
    <>
      {name.slice(0, idx)}
      <mark className="bg-yellow-200 dark:bg-yellow-800 rounded-sm px-0.5">
        {name.slice(idx, idx + query.length)}
      </mark>
      {name.slice(idx + query.length)}
    </>
  );
}

// Render the per-file actions twice — once in the row's "..." dropdown, once
// in the right-click context menu. Both menus must surface identical actions
// or users get a "right-click is missing things" surprise. Genericised over
// the underlying Item/Separator components so each call site uses the menu
// primitive that matches its trigger (DropdownMenu vs ContextMenu).
function renderRowActions(
  file: FileInfo,
  actions: FileRowActions,
  Item: typeof DropdownMenuItem | typeof ContextMenuItem,
  Separator: typeof DropdownMenuSeparator | typeof ContextMenuSeparator,
  defaultLockType?: string,
) {
  const other = defaultLockType === "indefinite" ? "timed" : "indefinite";
  return (
    <>
      {file.status === "Available" && (
        <>
          <Item onClick={() => actions.onCheckout(file.file_id, other)}>
            {other === "indefinite"
              ? "Edit (keep locked)"
              : "Edit (timed lock)"}
          </Item>
          <Separator />
        </>
      )}

      {file.status === "LockedByYou" && (
        <>
          <Item onClick={() => actions.onCancelCheckout(file.file_id)}>
            Discard & Release
          </Item>
          <Separator />
        </>
      )}

      {(file.status === "LockedByOther" || file.status === "LockedExpired") && (
        <>
          <Item
            variant="destructive"
            onClick={() => actions.onForceUnlock(file.file_id)}
          >
            Break lock
          </Item>
          <Separator />
        </>
      )}

      <Item onClick={() => actions.onDownloadCopy(file.file_id)}>
        View (read-only)
      </Item>
      <Item onClick={() => actions.onShowHistory(file.file_id)}>History</Item>
      <Item onClick={() => actions.onMove(file.file_id)}>
        <MoveRight className="size-4 mr-1.5" />
        Move to...
      </Item>
      <Separator />
      <Item
        variant="destructive"
        onClick={() => actions.onDelete(file.file_id)}
      >
        Delete
      </Item>
    </>
  );
}

export function FileRow({
  file,
  actions,
  isBusy,
  isModified,
  searchQuery,
  showFolder,
  defaultLockType,
}: FileRowProps) {
  const primaryButton = (() => {
    if (file.status === "Available") {
      return (
        <Button
          size="sm"
          disabled={isBusy}
          onClick={() => actions.onCheckout(file.file_id)}
        >
          {isBusy ? <Loader2 className="size-4 animate-spin" /> : "Edit"}
        </Button>
      );
    }
    if (file.status === "LockedByYou") {
      return (
        <Button
          size="sm"
          disabled={isBusy}
          onClick={() => actions.onCheckin(file.file_id)}
        >
          {isBusy ? (
            <Loader2 className="size-4 animate-spin" />
          ) : (
            "Save & Release"
          )}
        </Button>
      );
    }
    return null;
  })();

  return (
    <ContextMenu>
      <ContextMenuTrigger
        render={
          <div className="flex items-center justify-between gap-4 rounded-lg border bg-card px-4 py-3 transition-colors hover:bg-muted/50">
            <div className="flex items-center gap-3 min-w-0">
              {fileIcon(file.name)}
              <div className="flex flex-col gap-0.5 min-w-0">
                <div className="flex items-center gap-2 min-w-0">
                  <span className="font-medium truncate" title={file.name}>
                    <HighlightedName name={file.name} query={searchQuery} />
                  </span>
                  <LockBadge
                    status={file.status}
                    lockedBy={file.locked_by}
                    isModified={isModified}
                    expired={file.status === "LockedByYou" && file.expired}
                  />
                </div>
                {/* One line at any name length: the list gives each row a
                    fixed height (VirtualFileList ROW_HEIGHT). */}
                <div className="flex items-center gap-3 min-w-0 text-xs text-muted-foreground">
                  {showFolder && file.folder && (
                    <span
                      className="flex items-center gap-1 min-w-0"
                      title={file.folder}
                    >
                      <Folder className="size-3 shrink-0" />
                      <span className="truncate">{file.folder}</span>
                    </span>
                  )}
                  <span className="whitespace-nowrap shrink-0">
                    {formatSize(file.size)}
                  </span>
                  <span className="whitespace-nowrap shrink-0">
                    v{file.version}
                  </span>
                  <span
                    className="truncate min-w-0"
                    title={`by ${file.uploaded_by}`}
                  >
                    by {file.uploaded_by}
                  </span>
                  {file.uploaded_at && (
                    <span
                      className="whitespace-nowrap shrink-0"
                      title={format_datetime(file.uploaded_at)}
                    >
                      {formatRelativeTime(file.uploaded_at)}
                    </span>
                  )}
                </div>
              </div>
            </div>

            <div className="flex items-center gap-2 shrink-0">
              {primaryButton}
              <DropdownMenu>
                <DropdownMenuTrigger
                  render={
                    <Button
                      variant="ghost"
                      size="icon-sm"
                      disabled={isBusy}
                      title="More actions (or right-click row)"
                    >
                      <MoreHorizontal className="size-4" />
                      <span className="sr-only">Actions</span>
                    </Button>
                  }
                />
                <DropdownMenuContent align="end">
                  {renderRowActions(
                    file,
                    actions,
                    DropdownMenuItem,
                    DropdownMenuSeparator,
                    defaultLockType,
                  )}
                </DropdownMenuContent>
              </DropdownMenu>
            </div>
          </div>
        }
      />
      <ContextMenuContent>
        {renderRowActions(
          file,
          actions,
          ContextMenuItem,
          ContextMenuSeparator,
          defaultLockType,
        )}
      </ContextMenuContent>
    </ContextMenu>
  );
}
